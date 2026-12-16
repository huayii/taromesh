import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";

import {
  api,
  appConfig,
  closeWindow,
  rdpClipboardFiles,
  rdpClipboardTempDir,
  rdpSetClipboardFiles,
} from "../api";
import {
  createController,
  describeProfile,
  initialProfile,
  step,
  type Codec,
  type Controller,
  type Environment,
  type Profile,
} from "../rdp/autoProfile";
import { awaitTransfer, formatSize, leafName, startTransfer } from "../rdp/transfers";
import type {
  RdpCamera,
  RdpCaptureSource,
  RdpDisplay,
  RdpSessionView,
  RdpWhiteboardPoint,
  RdpWhiteboardStroke,
  RdpWindow,
} from "../types";
import TransferDock from "./TransferDock";
import { Icon } from "./icons";
import { t } from "../i18n";
import { formatNineDigitId } from "../ids";

type ServerMessage =
  | {
      type: "hello";
      width: number;
      height: number;
      codec: string;
      fps: number;
      codecs: string[];
      displays: RdpDisplay[];
      windows: RdpWindow[];
      cameras: RdpCamera[];
      whiteboard: RdpWhiteboardStroke[];
      whiteboard_visible: boolean;
      source: RdpCaptureSource;
      audio: boolean;
      audio_sample_rate: number;
      audio_channels: number;
      quality?: number;
      max_width?: number;
    }
  | { type: "control"; event: RdpServerControl }
  | { type: "clipboard_files"; paths: string[] }
  | { type: "clipboard_files_staged"; paths: string[] }
  | { type: "pong" }
  | { type: "error"; message: string };

type RdpSwitchEvent =
  | { type: "clipboard_text"; text: string }
  | { type: "clipboard_files"; paths: string[] }
  | { type: "clipboard_files_staged"; paths: string[] }
  | { type: "clipboard_files_changed"; count: number; total_bytes: number; names: string[] }
  | { type: "pong"; timestamp: number }
  | { type: "error"; message: string }
  | { type: "cursor_shape"; cursor?: string; image?: RdpCursorImage }
  | { type: "whiteboard_stroke"; stroke: RdpWhiteboardStroke }
  | { type: "whiteboard_clear" }
  | { type: "whiteboard_undo" }
  | { type: "whiteboard_visible"; visible: boolean };

type RdpServerControl = RdpSwitchEvent;

interface RdpCursorImage {
  width: number;
  height: number;
  hotspot_x: number;
  hotspot_y: number;
  rgba: string;
}

type ControlEvent =
  | { type: "mouse_move"; x: number; y: number }
  | { type: "mouse_button"; button: string; down: boolean }
  | { type: "mouse_wheel"; dx: number; dy: number }
  | { type: "key"; key: string; code: string; down: boolean }
  | { type: "text"; text: string }
  | { type: "set_capture_source"; source: RdpCaptureSource }
  | { type: "set_video_profile"; max_width: number; quality: number; fps: number }
  | { type: "set_codec"; codec: string }
  | { type: "clipboard_set"; text: string }
  | { type: "clipboard_get" }
  | { type: "clipboard_files_get" }
  | { type: "clipboard_files_set"; paths: string[]; paste: boolean }
  | { type: "clipboard_files_stage" }
  | { type: "whiteboard_stroke"; color: number; width: number; points: RdpWhiteboardPoint[] }
  | { type: "whiteboard_clear" }
  | { type: "whiteboard_undo" }
  | { type: "whiteboard_visible"; visible: boolean }
  | { type: "ping"; timestamp: number }
  | { type: "release_all" };

const QUALITY_OPTIONS: ReadonlyArray<readonly [number, string]> = [
  [40, "Smooth"],
  [70, "Standard"],
  [85, "HD"],
  [95, "Ultra HD"],
];

const FPS_OPTIONS: readonly number[] = [15, 24, 30, 60];

const RESOLUTION_OPTIONS: ReadonlyArray<readonly [number, string]> = [
  [0, "Original resolution"],
  [1920, "1920×1080"],
  [1600, "1600×900"],
  [1280, "1280×720"],
  [1024, "1024×768"],
  [800, "800×600"],
];

const VIEW_OPTIONS: ReadonlyArray<readonly [string, string]> = [
  ["fit", "Fit window"],
  ["original", "Original ratio"],
  ["50", "Zoom 50%"],
  ["75", "Zoom 75%"],
  ["100", "Zoom 100%"],
];

/** 小文件自动接收上限；超过则让用户确认，避免误触发起大传输。 */
const AUTO_RECEIVE_MAX_BYTES = 256 * 1024 * 1024;
const AUTO_RECEIVE_MAX_FILES = 500;
const METRICS_WINDOW_MS = 2000;

function drawStroke(
  context: CanvasRenderingContext2D,
  stroke: RdpWhiteboardStroke,
  width: number,
  height: number,
) {
  const points = stroke.points;
  if (!points.length) return;
  const color = `#${(stroke.color & 0xffffff).toString(16).padStart(6, "0")}`;
  const lineWidth = Math.max(1, stroke.width * Math.min(width, height));
  context.strokeStyle = color;
  context.fillStyle = color;
  context.lineWidth = lineWidth;
  context.lineCap = "round";
  context.lineJoin = "round";
  if (points.length === 1) {
    context.beginPath();
    context.arc(points[0].x * width, points[0].y * height, lineWidth / 2, 0, Math.PI * 2);
    context.fill();
    return;
  }
  context.beginPath();
  context.moveTo(points[0].x * width, points[0].y * height);
  for (let index = 1; index < points.length; index += 1) {
    context.lineTo(points[index].x * width, points[index].y * height);
  }
  context.stroke();
}

function hexColor(value: string): number {
  const parsed = Number.parseInt(value.replace("#", ""), 16);
  return Number.isFinite(parsed) ? parsed & 0xffffff : 0xff3b30;
}

function mouseButton(button: number): string {
  if (button === 1) return "middle";
  if (button === 2) return "right";
  if (button === 3) return "back";
  if (button === 4) return "forward";
  return "left";
}

function cursorValue(event: RdpSwitchEvent): string | null {
  if (event.type !== "cursor_shape") return null;
  if (event.cursor) return event.cursor;
  if (!event.image) return "default";
  try {
    const binary = atob(event.image.rgba);
    const pixels = new Uint8ClampedArray(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      pixels[index] = binary.charCodeAt(index);
    }
    const canvas = document.createElement("canvas");
    canvas.width = event.image.width;
    canvas.height = event.image.height;
    const context = canvas.getContext("2d");
    if (!context) return "default";
    context.putImageData(
      new ImageData(pixels, event.image.width, event.image.height),
      0,
      0,
    );
    return `url(${canvas.toDataURL("image/png")}) ${event.image.hotspot_x} ${event.image.hotspot_y}, auto`;
  } catch {
    return "default";
  }
}

function median(values: number[]): number | null {
  if (!values.length) return null;
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.floor(sorted.length / 2)];
}

function percentile(values: number[], ratio: number): number {
  if (!values.length) return 0;
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * ratio))];
}

interface RemoteClipboard {
  count: number;
  totalBytes: number;
  names: string[];
}

interface HudState {
  fps: number;
  rtt: number | null;
  mbps: number;
}

export default function RemoteDesktopWindow(props: {
  sessionId: string;
  onMessage?: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [session, setSession] = useState<RdpSessionView | null>(null);
  const [error, setError] = useState("");
  const [connected, setConnected] = useState(false);
  const [screen, setScreen] = useState({ width: 0, height: 0, codec: "", fps: 0 });
  const [displays, setDisplays] = useState<RdpDisplay[]>([]);
  const [windows, setWindows] = useState<RdpWindow[]>([]);
  const [cameras, setCameras] = useState<RdpCamera[]>([]);
  const [source, setSource] = useState<RdpCaptureSource>({ type: "display", index: 0 });
  const [viewMode, setViewMode] = useState<string>("fit");
  const [resolution, setResolution] = useState<number>(0);
  const [quality, setQuality] = useState<number>(85);
  const [fps, setFps] = useState<number>(30);
  const [autoMode, setAutoMode] = useState(true);
  // 编码锁定：null=自动（由自动档位选），jpeg/h264=用户手动锁定。
  const [codecLock, setCodecLock] = useState<Codec | null>(null);
  const codecLockRef = useRef<Codec | null>(null);
  const [profileNote, setProfileNote] = useState("");
  const [hud, setHud] = useState<HudState>({ fps: 0, rtt: null, mbps: 0 });
  const [audioOn, setAudioOn] = useState(false);
  const [muted, setMuted] = useState(false);
  const [whiteboardOpen, setWhiteboardOpen] = useState(false);
  const [strokes, setStrokes] = useState<RdpWhiteboardStroke[]>([]);
  const [draft, setDraft] = useState<RdpWhiteboardPoint[]>([]);
  const [color, setColor] = useState("#ff3b30");
  const [penWidth, setPenWidth] = useState(0.006);
  const [fullscreen, setFullscreen] = useState(false);
  const [cursor, setCursor] = useState("default");
  const [pendingRemote, setPendingRemote] = useState<RemoteClipboard | null>(null);
  const [receiving, setReceiving] = useState(false);

  const wsRef = useRef<WebSocket | null>(null);
  const sessionRef = useRef<RdpSessionView | null>(null);
  const openedRef = useRef(false);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const overlayRef = useRef<HTMLCanvasElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const decoderRef = useRef<VideoDecoder | null>(null);
  const decoderCodec = useRef("");
  const softwareRender = useRef(false);
  // 清晰优先（默认）：低延迟链路走 RGB JPEG，避免 H.264 4:2:0 抹糊小字。
  const preferClear = useRef(true);
  const jpegBusy = useRef(false);
  const fallbackJpeg = useRef(false);
  const draftRef = useRef<RdpWhiteboardPoint[]>([]);
  const drawing = useRef(false);
  const moveFrame = useRef<number | null>(null);
  const lastMove = useRef<{ x: number; y: number } | null>(null);
  const audioCtx = useRef<AudioContext | null>(null);
  const audioNext = useRef(0);
  const mutedRef = useRef(false);
  const lastNonCameraSource = useRef<RdpCaptureSource>({ type: "display", index: 0 });

  // 自动档位
  const autoRef = useRef(true);
  const controllerRef = useRef<Controller | null>(null);
  const profileRef = useRef<Profile>({ maxWidth: 0, quality: 85, fps: 30, codec: "jpeg" });
  const envRef = useRef<Environment>({
    hostWidth: 0,
    hostHeight: 0,
    hostCodecs: [],
    canDecodeH264: false,
    viewportPixelWidth: 0,
    forceJpeg: false,
    preferClear: true,
    rttMs: null,
  });
  const h264Supported = useRef(false);
  const rttSamples = useRef<number[]>([]);
  const frameTimes = useRef<number[]>([]);
  const videoBytes = useRef(0);
  const fpsRef = useRef(30);

  // 剪贴板接收/发送
  const stageResolver = useRef<((paths: string[]) => void) | null>(null);
  const receiveBusy = useRef(false);
  const uploadBusy = useRef(false);
  const noteTimer = useRef<number | null>(null);

  const notify = props.onMessage ?? (() => undefined);

  const send = (message: unknown) => {
    const ws = wsRef.current;
    if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(message));
  };
  const sendControl = (event: ControlEvent) => send({ type: "control", event });

  const ping = () => sendControl({ type: "ping", timestamp: Date.now() });

  const environment = (): Environment => {
    const canvas = canvasRef.current;
    const viewportPixelWidth = canvas
      ? Math.round(canvas.clientWidth * (window.devicePixelRatio || 1))
      : envRef.current.hostWidth;
    return {
      ...envRef.current,
      canDecodeH264: h264Supported.current,
      forceJpeg: softwareRender.current,
      preferClear: preferClear.current,
      lockedCodec: codecLockRef.current,
      viewportPixelWidth,
      rttMs: median(rttSamples.current.slice(-5)),
    };
  };

  const note = (text: string) => {
    setProfileNote(text);
    if (noteTimer.current !== null) window.clearTimeout(noteTimer.current);
    noteTimer.current = window.setTimeout(() => setProfileNote(""), 5000);
  };

  const applyProfile = (incoming: Profile, origin: "auto" | "manual") => {
    // 单一收口：用户锁定编码后，任何来源（自动档位/其它手动操）都不许改编码。
    // 在唯一入口挡一次，比在每个调用点重复判断更可靠。
    const profile: Profile = codecLockRef.current
      ? { ...incoming, codec: codecLockRef.current }
      : incoming;
    profileRef.current = profile;
    fpsRef.current = profile.fps;
    setResolution(profile.maxWidth);
    setQuality(profile.quality);
    setFps(profile.fps);
    setScreen((current) => ({ ...current, fps: profile.fps, codec: profile.codec }));
    // 显式锁定编码，避免 host 的“画质 >=90 自动 JPEG”覆盖自动选择。
    sendControl({ type: "set_codec", codec: profile.codec });
    sendControl({
      type: "set_video_profile",
      max_width: profile.maxWidth,
      quality: profile.quality,
      fps: profile.fps,
    });
    if (origin === "auto") note(t("Auto-adjusted: {profile}", { profile: describeProfile(profile) }));
  };

  const autoProbe = () => {
    const env = environment();
    envRef.current = env;
    const profile = initialProfile(env);
    controllerRef.current = createController(profile);
    applyProfile(profile, "auto");
    if (rttSamples.current.length === 0) ping();
  };

  /// 手动切换编码：空 = 自动（交回自动档位），jpeg/h264 = 锁定。
  /// 锁定后自动档位只调画质/分辨率/帧率，不再改编码。
  const chooseCodec = (value: string) => {
    const next: Codec | null = value === "jpeg" || value === "h264" ? value : null;
    codecLockRef.current = next;
    setCodecLock(next);
    if (next) {
      // 锁定：立即生效，之后自动档位也不会再改编码。
      applyProfile({ ...profileRef.current, codec: next }, "manual");
      note(t("Codec locked to {codec}", { codec: next === "jpeg" ? "JPEG" : "H.264" }));
      return;
    }
    // 自动：解除锁定。自动档位开着就让它重新决策，否则把选择权交回被控端。
    if (autoRef.current) {
      autoProbe();
    } else {
      sendControl({ type: "set_codec", codec: "auto" });
    }
    note(t("Codec back to auto"));
  };

  const manualProfile = (patch: Partial<Profile>) => {
    autoRef.current = false;
    setAutoMode(false);
    const base = profileRef.current;
    const next: Profile = { ...base, ...patch };
    // 手动选择高画质时回到 RGB JPEG，保证文字清晰；但用户显式锁定编码时不动。
    if (!codecLockRef.current && next.quality >= 90 && !softwareRender.current) next.codec = "jpeg";
    if (softwareRender.current) next.codec = "jpeg";
    applyProfile(next, "manual");
  };

  const requestStage = (): Promise<string[]> =>
    new Promise((resolve, reject) => {
      if (stageResolver.current) {
        reject(new Error(t("The previous clipboard request has not completed yet")));
        return;
      }
      stageResolver.current = resolve;
      sendControl({ type: "clipboard_files_stage" });
      window.setTimeout(() => {
        if (stageResolver.current === resolve) {
          stageResolver.current = null;
          reject(new Error(t("Timed out waiting for the peer to stage clipboard files")));
        }
      }, 30_000);
    });

  const receiveRemoteClipboard = async (info: RemoteClipboard | null) => {
    if (receiveBusy.current) return;
    const current = sessionRef.current;
    if (!current?.file_addr || !current.file_password) {
      setError(t("The backend service is too old; restart it and try the file clipboard again"));
      return;
    }
    receiveBusy.current = true;
    setReceiving(true);
    try {
      const paths = await requestStage();
      if (!paths.length) {
        notify("info", t("There are no files in the peer's clipboard to receive"));
        setPendingRemote(null);
        return;
      }
      const stamp = String(Date.now());
      const dest = await rdpClipboardTempDir(stamp);
      const label =
        info?.names?.length ? info.names.join("、") : t("{count} clipboard items", { count: paths.length });
      const id = await startTransfer({
        direction: "download",
        addr: current.file_addr,
        password: current.file_password,
        label,
        items: paths,
        dest,
        conflict: "rename",
      });
      const final = await awaitTransfer(id);
      if (final.state === "cancelled") {
        notify("info", t("Cancelled receiving clipboard files"));
        return;
      }
      if (final.state !== "done") throw new Error(final.error || t("Receive failed"));
      const names = final.names.length ? final.names : paths.map(leafName);
      const local = names.map((name) => `${dest}/${name}`);
      await rdpSetClipboardFiles(local);
      notify("ok", t("Received {count} files; paste in the current folder on this machine", { count: final.files_done }));
      setPendingRemote(null);
    } catch (cause) {
      const text = t("Failed to receive clipboard files: {error}", { error: String(cause) });
      setError(text);
      notify("error", text);
    } finally {
      receiveBusy.current = false;
      setReceiving(false);
    }
  };

  const sendClipboardFiles = async (paste: boolean): Promise<boolean> => {
    const files = await rdpClipboardFiles();
    if (!files.length) return false;
    if (uploadBusy.current) return true;
    const current = sessionRef.current;
    if (!current?.file_addr || !current.file_password) {
      setError(t("The backend service is too old; restart it and try the file clipboard again"));
      return true;
    }
    uploadBusy.current = true;
    try {
      const stamp = String(Date.now());
      const dest = `.clipboard/${stamp}`;
      const id = await startTransfer({
        direction: "upload",
        addr: current.file_addr,
        password: current.file_password,
        label: files.length === 1 ? leafName(files[0]) : t("{count} clipboard items", { count: files.length }),
        items: files,
        dest,
        conflict: "overwrite",
      });
      const final = await awaitTransfer(id);
      if (final.state === "cancelled") {
        notify("info", t("Cancelled sending clipboard files"));
        return true;
      }
      if (final.state !== "done") throw new Error(final.error || t("Send failed"));
      const names = final.names.length ? final.names : files.map(leafName);
      const paths = names.map((name) => `${dest}/${name}`);
      sendControl({ type: "clipboard_files_set", paths, paste });
      notify("ok", t("Sent {count} files", { count: final.files_done }));
      return true;
    } catch (cause) {
      const text = t("Failed to send clipboard files: {error}", { error: String(cause) });
      setError(text);
      notify("error", text);
      return true;
    } finally {
      uploadBusy.current = false;
    }
  };

  const pasteShortcut = async () => {
    if (uploadBusy.current) return;
    try {
      if (await sendClipboardFiles(true)) return;
    } catch (cause) {
      const text = t("Failed to send clipboard files: {error}", { error: String(cause) });
      setError(text);
      notify("error", text);
    }
    let text = "";
    try {
      text = await navigator.clipboard.readText();
    } catch {
      /* 浏览器可能拒绝读取；退化为只发送按键 */
    }
    if (text) sendControl({ type: "clipboard_set", text });
    sendControl({ type: "key", key: "v", code: "KeyV", down: true });
    sendControl({ type: "key", key: "v", code: "KeyV", down: false });
  };

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const status = await api.rdpStatus();
        const found = status.sessions.find((item) => item.session_id === props.sessionId);
        if (!alive) return;
        if (!found) {
          setError(t("The Remote Desktop session does not exist or has ended"));
          return;
        }
        setSession(found);
        sessionRef.current = found;

        const loadedConfig = await appConfig().catch(() => null);
        if (loadedConfig) {
          softwareRender.current = Boolean(loadedConfig.rdp?.disable_hardware_rendering);
          // 画面偏好：clear（默认，清晰优先）/ smooth（流畅优先）。
          preferClear.current = loadedConfig.rdp?.video_mode !== "smooth";
        }
        if (typeof VideoDecoder !== "undefined" && VideoDecoder.isConfigSupported) {
          const support = await VideoDecoder.isConfigSupported({
            codec: "avc1.640028",
            optimizeForLatency: true,
            // WebCodecs 的 AVC 扩展在部分 TS lib 里还没声明。
            ...({ avc: { format: "annexb" } } as object),
          }).catch(() => null);
          h264Supported.current = Boolean(support?.supported);
        }
        envRef.current = { ...envRef.current, forceJpeg: softwareRender.current };
        if (!alive) return;

        const ws = new WebSocket(`${found.ws_url}`);
        ws.binaryType = "arraybuffer";
        wsRef.current = ws;
        ws.onopen = () => {
          openedRef.current = true;
          setConnected(true);
        };
        ws.onmessage = (event) => {
          if (typeof event.data === "string") {
            handleServerMessage(event.data);
          } else if (event.data instanceof ArrayBuffer && !playAudio(event.data)) {
            void drawPacket(event.data);
          }
        };
        ws.onerror = () => setError(t("Remote Desktop WebSocket connection failed"));
        ws.onclose = () => {
          const wasConnected = openedRef.current;
          openedRef.current = false;
          setConnected(false);
          setError((current) => current || t("The Remote Desktop session was disconnected"));
          if (wasConnected && alive) {
            window.setTimeout(() => {
              if (alive) void closeWindow(`rdp-${props.sessionId}`);
            }, 900);
          }
        };
      } catch (cause) {
        if (alive) setError(String(cause));
      }
    })();
    return () => {
      alive = false;
      openedRef.current = false;
      wsRef.current?.close();
      wsRef.current = null;
      decoderRef.current?.close();
      decoderRef.current = null;
      audioCtx.current?.close().catch(() => undefined);
      audioCtx.current = null;
      if (moveFrame.current !== null) cancelAnimationFrame(moveFrame.current);
      if (noteTimer.current !== null) window.clearTimeout(noteTimer.current);
      stageResolver.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.sessionId]);

  // 失焦时浏览器可能收不到 keyup；主动释放，避免远端修饰键卡住。
  useEffect(() => {
    const release = () => {
      const ws = wsRef.current;
      if (ws?.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "control", event: { type: "release_all" } }));
      }
    };
    const onVisibility = () => {
      if (document.hidden) release();
    };
    window.addEventListener("blur", release);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("blur", release);
      document.removeEventListener("visibilitychange", onVisibility);
      release();
    };
  }, []);

  // 每 2 秒：刷新 HUD、必要时调整档位、补一次 RTT 探测。
  useEffect(() => {
    if (!connected) return;
    const timer = window.setInterval(() => {
      const now = performance.now();
      const times = frameTimes.current.filter((at) => now - at <= METRICS_WINDOW_MS);
      frameTimes.current = times;
      const drawnFps = times.length / (METRICS_WINDOW_MS / 1000);
      const gaps: number[] = [];
      for (let index = 1; index < times.length; index += 1) {
        gaps.push(times[index] - times[index - 1]);
      }
      const gapP95 = percentile(gaps, 0.95);
      const rtt = median(rttSamples.current.slice(-5));
      const mbps = (videoBytes.current * 8) / 1e6 / (METRICS_WINDOW_MS / 1000);
      videoBytes.current = 0;
      setHud({ fps: drawnFps, rtt, mbps });

      if (autoRef.current && controllerRef.current) {
        const env = environment();
        envRef.current = env;
        const decision = step(
          controllerRef.current,
          { drawnFps, gapP95Ms: gapP95 || 0, rttMs: rtt },
          env,
        );
        controllerRef.current = decision.controller;
        if (decision.changed) {
          applyProfile(decision.changed.profile, "auto");
          note(decision.changed.reason);
        }
      }
      ping();
    }, METRICS_WINDOW_MS);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected]);

  useEffect(() => {
    const onChange = () => {
      const active = document.fullscreenElement === stageRef.current;
      setFullscreen(active);
      if (active) {
        try {
          (navigator as unknown as { keyboard?: { lock?: () => Promise<void> } }).keyboard
            ?.lock?.()
            ?.catch?.(() => undefined);
        } catch {
          /* keyboard lock is best-effort */
        }
        window.setTimeout(() => canvasRef.current?.focus(), 50);
      }
    };
    const keepFullscreen = (event: KeyboardEvent) => {
      if (document.fullscreenElement === stageRef.current && event.key === "Escape") {
        event.preventDefault();
      }
    };
    document.addEventListener("fullscreenchange", onChange);
    document.addEventListener("keydown", keepFullscreen, true);
    return () => {
      document.removeEventListener("fullscreenchange", onChange);
      document.removeEventListener("keydown", keepFullscreen, true);
    };
  }, []);

  useEffect(() => {
    const canvas = overlayRef.current;
    if (!canvas) return;
    const width = Math.max(1, screen.width);
    const height = Math.max(1, screen.height);
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    const context = canvas.getContext("2d");
    if (!context) return;
    context.clearRect(0, 0, width, height);
    for (const stroke of strokes) drawStroke(context, stroke, width, height);
    if (draft.length) {
      drawStroke(context, { color: hexColor(color), width: penWidth, points: draft }, width, height);
    }
  }, [strokes, draft, screen.width, screen.height, color, penWidth]);

  const countFrame = () => {
    const now = performance.now();
    frameTimes.current.push(now);
    if (frameTimes.current.length > 600) frameTimes.current.shift();
  };

  const drawVideoFrame = (frame: VideoFrame) => {
    const canvas = canvasRef.current;
    if (canvas) {
      if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
        canvas.width = frame.displayWidth;
        canvas.height = frame.displayHeight;
      }
      canvas.getContext("2d")?.drawImage(frame, 0, 0);
      setScreen((current) =>
        current.width === frame.displayWidth && current.height === frame.displayHeight
          ? current
          : { ...current, width: frame.displayWidth, height: frame.displayHeight },
      );
    }
    countFrame();
    frame.close();
  };

  const decoderFailure = (cause: unknown) => {
    setError(t("Video decoding failed: {error}", { error: String(cause) }));
    if (fallbackJpeg.current || softwareRender.current) return;
    // H.264 硬解/软解失败：退回 JPEG，自动模式同步记住本机不适合 H.264。
    fallbackJpeg.current = true;
    h264Supported.current = false;
    const next: Profile = { ...profileRef.current, codec: "jpeg" };
    controllerRef.current = createController(next);
    applyProfile(next, "auto");
  };

  const ensureDecoder = (codec: string) => {
    if (codec === "jpeg") {
      decoderRef.current?.close();
      decoderRef.current = null;
      decoderCodec.current = "";
      return true;
    }
    if (decoderRef.current && decoderCodec.current === codec) return true;
    decoderRef.current?.close();
    decoderRef.current = null;
    decoderCodec.current = "";
    if (typeof VideoDecoder === "undefined") {
      setError(t("This WebView does not support WebCodecs"));
      return false;
    }
    try {
      const decoder = new VideoDecoder({
        output: drawVideoFrame,
        error: decoderFailure,
      });
      decoder.configure({
        codec:
          codec === "vp8"
            ? "vp8"
            : codec === "vp9"
              ? "vp09.00.10.08"
              : codec === "av1"
                ? "av01.0.04M.08"
                : codec === "h264"
                  ? "avc1.640028"
                  : "hvc1.1.6.L93.B0",
        optimizeForLatency: true,
        ...(codec === "h264" ? { avc: { format: "annexb" as const } } : {}),
      });
      decoderRef.current = decoder;
      decoderCodec.current = codec;
      return true;
    } catch (cause) {
      setError(t("Decoder initialization failed: {error}", { error: String(cause) }));
      return false;
    }
  };

  const drawPacket = async (buffer: ArrayBuffer) => {
    const bytes = new Uint8Array(buffer);
    if (bytes.length < 24 || String.fromCharCode(...bytes.subarray(0, 4)) !== "RFV1") return;
    const view = new DataView(buffer);
    const codecByte = bytes[5];
    const keyframe = bytes[6] !== 0;
    const sequence = view.getUint32(8, true);
    const width = view.getUint32(12, true);
    const height = view.getUint32(16, true);
    const payloadLen = view.getUint32(20, true);
    if (24 + payloadLen > bytes.length) return;
    videoBytes.current += bytes.length;
    const codec =
      codecByte === 0
        ? "jpeg"
        : codecByte === 1
          ? "vp8"
          : codecByte === 2
            ? "vp9"
            : codecByte === 3
              ? "av1"
              : codecByte === 4
                ? "h264"
                : "h265";
    setScreen((current) =>
      current.width === width && current.height === height && current.codec === codec
        ? current
        : { ...current, width, height, codec },
    );
    const payload = bytes.subarray(24, 24 + payloadLen);
    if (codec === "jpeg") {
      // 只保留最新一帧：上一帧还在解码时直接跳过，避免延迟累积。
      if (jpegBusy.current) return;
      jpegBusy.current = true;
      try {
        if (decoderCodec.current) {
          decoderRef.current?.close();
          decoderRef.current = null;
          decoderCodec.current = "";
        }
        const bitmap = await createImageBitmap(new Blob([payload], { type: "image/jpeg" }));
        const canvas = canvasRef.current;
        if (canvas) {
          if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
            canvas.width = bitmap.width;
            canvas.height = bitmap.height;
          }
          canvas.getContext("2d")?.drawImage(bitmap, 0, 0);
        }
        bitmap.close();
        countFrame();
      } catch (cause) {
        setError(t("Video frame decoding failed: {error}", { error: String(cause) }));
      } finally {
        jpegBusy.current = false;
      }
      return;
    }
    if (!ensureDecoder(codec)) return;
    try {
      decoderRef.current?.decode(
        new EncodedVideoChunk({
          type: keyframe ? "key" : "delta",
          timestamp: Math.round((sequence * 1_000_000) / Math.max(1, fpsRef.current || 12)),
          data: payload,
        }),
      );
    } catch (cause) {
      decoderFailure(cause);
    }
  };

  const playAudio = (buffer: ArrayBuffer): boolean => {
    const bytes = new Uint8Array(buffer);
    if (bytes.length < 20 || String.fromCharCode(...bytes.subarray(0, 4)) !== "RDA1") return false;
    if (mutedRef.current) return true;
    const view = new DataView(buffer);
    const channels = Math.min(8, Math.max(1, bytes[6]));
    const rate = view.getUint32(8, true) || 48000;
    const payload = view.getUint32(16, true);
    if (20 + payload > bytes.length) return true;
    const frames = Math.floor(payload / 2 / channels);
    if (frames <= 0) return true;
    let context = audioCtx.current;
    if (!context) {
      context = new AudioContext({ latencyHint: "interactive" });
      audioCtx.current = context;
      audioNext.current = 0;
    }
    const audio = context.createBuffer(channels, frames, rate);
    for (let channel = 0; channel < channels; channel += 1) {
      const data = audio.getChannelData(channel);
      for (let frame = 0; frame < frames; frame += 1) {
        data[frame] = view.getInt16(20 + (frame * channels + channel) * 2, true) / 32768;
      }
    }
    const source = context.createBufferSource();
    source.buffer = audio;
    source.connect(context.destination);
    const now = context.currentTime;
    let start = Math.max(audioNext.current, now + 0.02);
    if (start > now + 0.5 || start < now - 0.05) start = now + 0.02;
    source.start(start);
    audioNext.current = start + audio.duration;
    return true;
  };

  const handleServerMessage = (text: string) => {
    let message: ServerMessage;
    try {
      message = JSON.parse(text) as ServerMessage;
    } catch {
      return;
    }
    if (message.type === "hello") {
      envRef.current = {
        ...envRef.current,
        hostWidth: message.width,
        hostHeight: message.height,
        hostCodecs: (message.codecs ?? []).map((codec) => codec.toLowerCase()),
      };
      setScreen({
        width: message.width,
        height: message.height,
        codec: message.codec,
        fps: message.fps || 30,
      });
      setDisplays(message.displays ?? []);
      setWindows(message.windows ?? []);
      setCameras(message.cameras ?? []);
      setStrokes(message.whiteboard ?? []);
      setWhiteboardOpen(Boolean(message.whiteboard_visible));
      setSource(message.source ?? { type: "display", index: 0 });
      setAudioOn(Boolean(message.audio));
      if (message.max_width !== undefined) setResolution(message.max_width);
      if (message.quality !== undefined) setQuality(message.quality);
      if (message.fps) setFps(message.fps);
      // 先测几轮 RTT，再按两端环境选初始档位（约 1.2 秒内完成，避免首帧
      // 解码忙时用空样本误判链路，把局域网误选成 H.264）。
      for (let index = 0; index < 6; index += 1) {
        window.setTimeout(() => ping(), index * 80);
      }
      window.setTimeout(() => {
        if (autoRef.current) autoProbe();
      }, 1200);
      return;
    }
    if (message.type === "clipboard_files_staged") {
      const resolve = stageResolver.current;
      stageResolver.current = null;
      resolve?.(message.paths ?? []);
      return;
    }
    if (message.type === "error") setError(message.message);
    if (message.type !== "control") return;
    const event = message.event;
    if (event.type === "pong") {
      const rtt = Math.max(0, Date.now() - event.timestamp);
      rttSamples.current.push(rtt);
      if (rttSamples.current.length > 20) rttSamples.current.shift();
      return;
    }
    if (event.type === "clipboard_files_staged") {
      const resolve = stageResolver.current;
      stageResolver.current = null;
      resolve?.(event.paths ?? []);
      return;
    }
    if (event.type === "clipboard_files_changed") {
      const info: RemoteClipboard = {
        count: event.count,
        totalBytes: event.total_bytes,
        names: event.names ?? [],
      };
      setPendingRemote(info);
      if (
        info.count <= AUTO_RECEIVE_MAX_FILES &&
        info.totalBytes <= AUTO_RECEIVE_MAX_BYTES
      ) {
        void receiveRemoteClipboard(info);
      } else {
        notify(
          "info",
          t("The peer copied {count} items ({size}); click \"Receive file clipboard\" to start the transfer", { count: info.count, size: formatSize(info.totalBytes) }),
        );
      }
      return;
    }
    if (event.type === "clipboard_files") {
      const paths = event.paths ?? [];
      notify(
        "info",
        paths.length
          ? t("Peer clipboard: {names}", { names: `${paths.slice(0, 5).join("，")}${paths.length > 5 ? " …" : ""}` })
          : t("There are no files in the peer's clipboard"),
      );
      return;
    }
    if (event.type === "clipboard_text") {
      if (!event.text) return;
      void navigator.clipboard.writeText(event.text).then(
        () => notify("ok", t("Read the peer's clipboard")),
        () => notify("error", t("Failed to write to the local clipboard")),
      );
      return;
    }
    if (event.type === "error") {
      setError(event.message);
      return;
    }
    const nextCursor = cursorValue(event);
    if (nextCursor) {
      setCursor(nextCursor);
      return;
    }
    if (event.type === "whiteboard_stroke") {
      setStrokes((current) => [...current, event.stroke]);
    } else if (event.type === "whiteboard_clear") {
      setStrokes([]);
    } else if (event.type === "whiteboard_undo") {
      setStrokes((current) => current.slice(0, -1));
    } else if (event.type === "whiteboard_visible") {
      setWhiteboardOpen(event.visible);
    }
  };

  const flushMove = () => {
    moveFrame.current = null;
    if (lastMove.current) {
      sendControl({ type: "mouse_move", x: lastMove.current.x, y: lastMove.current.y });
    }
  };
  const queueMove = (x: number, y: number) => {
    lastMove.current = { x, y };
    if (moveFrame.current === null) moveFrame.current = requestAnimationFrame(flushMove);
  };
  /**
   * 把鼠标位置换算成远端画面的 0..1 坐标。
   *
   * canvas 的 CSS 盒子可能比画面内容大（`object-contain` / `max-h` 会把
   * 画面居中留黑边），直接按盒子尺寸归一化会让鼠标越靠边越偏。这里按
   * 远端画面原始宽高比算出**实际内容矩形**，只在这个矩形里映射。
   */
  const normalizedPoint = (
    event: { clientX: number; clientY: number; currentTarget: HTMLCanvasElement },
  ) => {
    const rect = event.currentTarget.getBoundingClientRect();
    let left = rect.left;
    let top = rect.top;
    let width = rect.width;
    let height = rect.height;
    const naturalWidth = screen.width;
    const naturalHeight = screen.height;
    if (naturalWidth > 0 && naturalHeight > 0 && width > 0 && height > 0) {
      const scale = Math.min(width / naturalWidth, height / naturalHeight);
      const contentWidth = naturalWidth * scale;
      const contentHeight = naturalHeight * scale;
      left += (width - contentWidth) / 2;
      top += (height - contentHeight) / 2;
      width = contentWidth;
      height = contentHeight;
    }
    return {
      x: Math.min(1, Math.max(0, (event.clientX - left) / width)),
      y: Math.min(1, Math.max(0, (event.clientY - top) / height)),
    };
  };

  const localPoint = (event: MouseEvent<HTMLCanvasElement>) => normalizedPoint(event);

  const overlayPoint = (event: ReactPointerEvent<HTMLCanvasElement>) => normalizedPoint(event);

  const sourceKey =
    source.type === "display"
      ? `display:${source.index}`
      : source.type === "window"
        ? `window:${source.id}`
        : `camera:${source.index}`;
  const cameraActive = source.type === "camera";

  const changeSource = (value: string) => {
    if (source.type !== "camera") lastNonCameraSource.current = source;
    const next: RdpCaptureSource = value.startsWith("window:")
      ? { type: "window", id: Number(value.slice(7)) }
      : value.startsWith("camera:")
        ? { type: "camera", index: Number(value.slice(7)) }
        : { type: "display", index: Number(value.slice(8)) };
    setSource(next);
    sendControl({ type: "set_capture_source", source: next });
  };

  const toggleCamera = () => {
    if (cameraActive) {
      const previous = lastNonCameraSource.current;
      changeSource(
        previous.type === "window"
          ? `window:${previous.id}`
          : `display:${previous.type === "display" ? previous.index : 0}`,
      );
      return;
    }
    if (!cameras.length) {
      notify("info", t("The peer has no available camera"));
      return;
    }
    changeSource(`camera:${cameras[0].index}`);
  };

  const toggleSound = () => {
    if (!audioOn) {
      notify("info", t("The peer has not enabled audio capture (Rdp.audio_enabled=0)"));
      return;
    }
    const next = !muted;
    mutedRef.current = next;
    setMuted(next);
    if (next) audioNext.current = 0;
  };

  const toggleAuto = () => {
    const next = !autoMode;
    autoRef.current = next;
    setAutoMode(next);
    if (next) autoProbe();
    else note(t("Switched to manual profile"));
  };

  const toggleFullscreen = async () => {
    if (document.fullscreenElement) {
      await document.exitFullscreen().catch(() => undefined);
    } else {
      await stageRef.current?.requestFullscreen().catch((cause) => setError(String(cause)));
    }
  };

  const beginWhiteboard = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!whiteboardOpen || event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    drawing.current = true;
    const point = overlayPoint(event);
    draftRef.current = [point];
    setDraft([point]);
  };
  const moveWhiteboard = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!drawing.current) return;
    const point = overlayPoint(event);
    const points = draftRef.current;
    const last = points[points.length - 1];
    if (last && Math.hypot(point.x - last.x, point.y - last.y) < 0.0015) return;
    if (points.length >= 4096) return;
    points.push(point);
    setDraft([...points]);
  };
  const finishWhiteboard = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!drawing.current) return;
    drawing.current = false;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    const points = draftRef.current;
    draftRef.current = [];
    setDraft([]);
    if (!points.length) return;
    const stroke = { color: hexColor(color), width: penWidth, points };
    setStrokes((current) => [...current, stroke]);
    sendControl({ type: "whiteboard_stroke", ...stroke });
  };
  const toggleWhiteboard = () => {
    const next = !whiteboardOpen;
    setWhiteboardOpen(next);
    sendControl({ type: "whiteboard_visible", visible: next });
    if (!next) {
      drawing.current = false;
      draftRef.current = [];
      setDraft([]);
    }
  };

  const disconnect = async () => {
    try {
      await api.rdpDisconnect(props.sessionId);
    } finally {
      await closeWindow(`rdp-${props.sessionId}`);
      await closeWindow(`files-${props.sessionId}`);
    }
  };

  const canvasClass = useMemo(() => {
    if (fullscreen) return "block max-h-full max-w-full object-contain";
    if (viewMode === "original") return "block max-w-none";
    if (viewMode === "fit") return "block max-h-[calc(100vh-15rem)] w-auto max-w-full";
    return "block max-w-full";
  }, [fullscreen, viewMode]);

  const resolutionChoices = useMemo<ReadonlyArray<readonly [number, string]>>(() => {
    if (RESOLUTION_OPTIONS.some(([value]) => value === resolution)) return RESOLUTION_OPTIONS;
    return [[resolution, ""], ...RESOLUTION_OPTIONS];
  }, [resolution]);

  const qualityChoices = useMemo<ReadonlyArray<readonly [number, string]>>(() => {
    if (QUALITY_OPTIONS.some(([value]) => value === quality)) return QUALITY_OPTIONS;
    return [[quality, ""], ...QUALITY_OPTIONS];
  }, [quality]);

  const fpsChoices = useMemo<number[]>(() => {
    const values = new Set<number>([...FPS_OPTIONS, fps]);
    return [...values].sort((left, right) => left - right);
  }, [fps]);

  const selectClass =
    "h-8 rounded-lg border border-line bg-white px-2 text-xs text-ink-700 outline-none transition hover:border-brand-200 focus:border-brand-400 focus:ring-2 focus:ring-brand-100";

  return (
    <div className="flex h-screen flex-col bg-page text-ink-900">
      <header className="flex flex-wrap items-center gap-2 border-b border-line bg-white/95 px-3 py-2 text-xs shadow-sm">
        <span className="shrink-0 font-mono text-sm font-semibold text-brand-700">
          {session ? formatNineDigitId(session.service_id) : props.sessionId.slice(0, 8)}
        </span>
        <span className={`tag shrink-0 ${connected ? "bg-ok-soft text-ok" : "bg-warn-soft text-warn"}`}>
          <span className={`h-1.5 w-1.5 rounded-full ${connected ? "bg-ok" : "bg-warn"}`} />
          {connected ? t("Connected") : t("Connecting…")}
        </span>
        <button
          className={`btn btn-sm shrink-0 ${autoMode ? "btn-primary" : "btn-ghost"}`}
          onClick={toggleAuto}
          title={t("Automatically choose quality, frame rate and resolution based on both ends' environments and the live frame rate")}
        >
          <Icon name="sparkles" size={14} />
          {t("Auto")}
        </button>
        <span className="mx-1 hidden h-5 w-px bg-line sm:block" />
        <select
          className={`${selectClass} max-w-[190px]`}
          value={sourceKey}
          onChange={(event) => changeSource(event.target.value)}
          title={t("Capture source")}
        >
          {displays.map((display) => (
            <option key={`d${display.index}`} value={`display:${display.index}`}>
              {t("Display {index} · {width}×{height}", { index: display.index + 1, width: display.width, height: display.height })}
            </option>
          ))}
          {windows.map((window) => (
            <option key={`w${window.id}`} value={`window:${window.id}`}>
              {t("Window · {title}", { title: window.title })}
            </option>
          ))}
          {cameras.map((camera) => (
            <option key={`c${camera.index}`} value={`camera:${camera.index}`}>
              {t("Camera · {name}", { name: camera.name })}
            </option>
          ))}
        </select>
        <button
          className={`btn btn-sm shrink-0 ${cameraActive ? "btn-primary" : "btn-ghost"}`}
          onClick={toggleCamera}
          disabled={!cameraActive && cameras.length === 0}
          title={cameras.length ? t("Toggle camera preview") : t("The peer has no available camera")}
        >
          <Icon name="camera" size={14} />
          {cameraActive ? t("Turn off camera") : t("Camera")}
        </button>
        <select
          className={selectClass}
          value={viewMode}
          onChange={(event) => setViewMode(event.target.value)}
          title={t("Display scale")}
        >
          {VIEW_OPTIONS.map(([value, label]) => (
            <option key={value} value={value}>
              {t(label)}
            </option>
          ))}
        </select>
        <select
          className={selectClass}
          value={resolution}
          onChange={(event) => manualProfile({ maxWidth: Number(event.target.value) })}
          title={t("Remote encoding resolution (switches to manual after selection)")}
        >
          {resolutionChoices.map(([value, label]) => (
            <option key={value} value={value}>
              {label ? t(label) : t("{px}px · Auto", { px: value })}
            </option>
          ))}
        </select>
        <select
          className={selectClass}
          value={codecLock ?? ""}
          onChange={(event) => chooseCodec(event.target.value)}
          title={t("Video codec (Auto follows the link and both ends' decoding capability)")}
        >
          <option value="">{t("Codec · Auto")}</option>
          <option value="jpeg">JPEG</option>
          <option value="h264">H.264</option>
        </select>
        <select
          className={selectClass}
          value={quality}
          onChange={(event) => manualProfile({ quality: Number(event.target.value) })}
          title={t("Quality (switches to manual after selection)")}
        >
          {qualityChoices.map(([value, label]) => (
            <option key={value} value={value}>
              {label ? t(label) : t("Auto {quality}", { quality: value })}
            </option>
          ))}
        </select>
        <select
          className={selectClass}
          value={fps}
          onChange={(event) => manualProfile({ fps: Number(event.target.value) })}
          title={t("Frame rate (switches to manual after selection)")}
        >
          {fpsChoices.map((value) => (
            <option key={value} value={value}>
              {value} FPS
            </option>
          ))}
        </select>
        <details className="relative shrink-0">
          <summary className="flex cursor-pointer list-none items-center gap-1 rounded-lg border border-line bg-white px-2 py-1.5 text-xs text-ink-700 transition hover:border-brand-200 hover:bg-brand-50">
            <Icon name="clipboard" size={14} />
            {t("Clipboard")}
          </summary>
          <div className="menu w-60">
            <button
              className="btn-ghost w-full justify-start"
              onClick={() => {
                void navigator.clipboard.readText().then(
                  (text) => {
                    if (text) sendControl({ type: "clipboard_set", text });
                  },
                  () => notify("error", t("Failed to read the local clipboard")),
                );
              }}
            >
              {t("Send text clipboard")}
            </button>
            <button
              className="btn-ghost w-full justify-start"
              onClick={() => sendControl({ type: "clipboard_get" })}
            >
              {t("Fetch text clipboard")}
            </button>
            <button
              className="btn-ghost w-full justify-start"
              disabled={uploadBusy.current}
              onClick={() => void sendClipboardFiles(false)}
            >
              {t("Send file clipboard")}
            </button>
            <button
              className="btn-ghost w-full justify-start"
              disabled={receiving || receiveBusy.current}
              onClick={() => void receiveRemoteClipboard(null)}
            >
              {receiving ? t("Receiving…") : t("Receive file clipboard")}
            </button>
            <button
              className="btn-ghost w-full justify-start"
              onClick={() => sendControl({ type: "clipboard_files_get" })}
            >
              {t("View the peer's file clipboard")}
            </button>
            <p className="px-1 text-[11px] leading-4 text-ink-400">
              {t("Files are pasted directly into the remote current folder; large files show progress and can be cancelled; name conflicts are prompted for overwrite by Explorer.")}
            </p>
          </div>
        </details>
        <details className="relative shrink-0">
          <summary className="flex cursor-pointer list-none items-center gap-1 rounded-lg border border-line bg-white px-2 py-1.5 text-xs text-ink-700 transition hover:border-brand-200 hover:bg-brand-50">
            <Icon name="pen" size={14} />
            {t("Whiteboard")}
          </summary>
          <div className="menu w-64">
            <button className={whiteboardOpen ? "btn-primary" : "btn-ghost"} onClick={toggleWhiteboard}>
              {whiteboardOpen ? t("Close whiteboard") : t("Open whiteboard")}
            </button>
            <div className="flex items-center gap-2">
              <input
                type="color"
                value={color}
                onChange={(event) => setColor(event.target.value)}
                className="h-7 w-9 cursor-pointer rounded-lg border border-line bg-transparent p-0"
              />
              <input
                type="range"
                min={0.001}
                max={0.02}
                step={0.001}
                value={penWidth}
                onChange={(event) => setPenWidth(Number(event.target.value))}
                className="w-24 accent-brand-500"
              />
            </div>
            <div className="flex gap-2">
              <button
                className="btn-ghost flex-1"
                onClick={() => {
                  setStrokes((current) => current.slice(0, -1));
                  sendControl({ type: "whiteboard_undo" });
                }}
              >
                {t("Undo")}
              </button>
              <button
                className="btn-ghost flex-1"
                onClick={() => {
                  setStrokes([]);
                  sendControl({ type: "whiteboard_clear" });
                }}
              >
                {t("Clear")}
              </button>
            </div>
          </div>
        </details>
        {audioOn ? (
          <button
            className={`btn btn-sm shrink-0 ${muted ? "btn-ghost" : "btn-primary"}`}
            onClick={toggleSound}
            aria-pressed={!muted}
            title={muted ? t("Turn on remote audio") : t("Turn off remote audio")}
          >
            <Icon name={muted ? "volumeOff" : "volume"} size={14} />
            {muted ? t("Muted") : t("Audio")}
          </button>
        ) : (
          <button
            className="btn btn-sm btn-ghost shrink-0 opacity-50"
            onClick={toggleSound}
            title={t("The peer has not enabled audio capture (Rdp.audio_enabled=0)")}
          >
            <Icon name="volumeOff" size={14} />
            {t("Audio")}
          </button>
        )}
        <span className="ml-auto hidden shrink-0 font-mono text-[11px] text-ink-400 xl:inline">
          {screen.width || "—"}×{screen.height || "—"} · {screen.codec || "—"} ·{" "}
          {hud.fps.toFixed(0)}/{profileRef.current.fps} FPS
          {hud.rtt !== null ? ` · ${hud.rtt}ms` : ""}
        </span>
        <button className="btn btn-sm btn-ghost shrink-0" onClick={() => void toggleFullscreen()}>
          <Icon name={fullscreen ? "minimize" : "expand"} size={14} />
          {fullscreen ? t("Exit fullscreen") : t("Fullscreen")}
        </button>
        <button className="btn btn-sm btn-danger shrink-0" onClick={() => void disconnect()}>
          <Icon name="power" size={14} />
          {t("Disconnect")}
        </button>
      </header>

      {error ? (
        <div className="flex items-center gap-2 border-b border-bad/20 bg-bad-soft px-3 py-1.5 text-xs text-bad">
          <Icon name="alert" size={14} />
          <span className="min-w-0 flex-1">{error}</span>
          <button className="rounded p-0.5 hover:bg-bad/10" onClick={() => setError("")}>
            <Icon name="close" size={14} />
          </button>
        </div>
      ) : null}

      <div
        ref={stageRef}
        className={`rdp-stage relative flex flex-1 items-center justify-center overflow-auto bg-black ${
          fullscreen ? "p-0" : "p-3"
        }`}
      >
        <div
          className={`relative ${
            viewMode === "original" ? "w-fit" : viewMode === "fit" ? "max-w-full" : "w-full"
          }`}
        >
          <canvas
            ref={canvasRef}
            tabIndex={0}
            autoFocus
            className={`${canvasClass} outline-none`}
            style={{
              ...(viewMode === "50"
                ? { width: "50%" }
                : viewMode === "75"
                  ? { width: "75%" }
                  : viewMode === "100"
                    ? { width: "100%" }
                    : {}),
              cursor: whiteboardOpen ? "crosshair" : cameraActive ? "default" : cursor,
            }}
            onMouseMove={(event) => {
              if (cameraActive || whiteboardOpen) return;
              const point = localPoint(event);
              queueMove(point.x, point.y);
            }}
            onMouseDown={(event) => {
              event.currentTarget.focus();
              if (cameraActive || whiteboardOpen) return;
              sendControl({ type: "mouse_button", button: mouseButton(event.button), down: true });
            }}
            onMouseUp={(event) => {
              if (cameraActive || whiteboardOpen) return;
              sendControl({ type: "mouse_button", button: mouseButton(event.button), down: false });
            }}
            onContextMenu={(event) => event.preventDefault()}
            onWheel={(event) => {
              event.preventDefault();
              if (cameraActive || whiteboardOpen) return;
              sendControl({ type: "mouse_wheel", dx: event.deltaX, dy: event.deltaY });
            }}
            onKeyDown={(event) => {
              if (cameraActive || whiteboardOpen) return;
              if (["F5", "F12"].includes(event.key) && !fullscreen) return;
              const modifier = event.ctrlKey || event.metaKey;
              const lower = event.key.toLowerCase();
              if (modifier && !event.shiftKey && !event.altKey && lower === "c") {
                event.preventDefault();
                // 远端复制后由 host 的剪贴板监听主动通知，这里只转发按键。
                sendControl({ type: "key", key: event.key, code: event.code, down: true });
                return;
              }
              if (modifier && !event.shiftKey && !event.altKey && lower === "v") {
                event.preventDefault();
                void pasteShortcut();
                return;
              }
              event.preventDefault();
              sendControl({ type: "key", key: event.key, code: event.code, down: true });
            }}
            onKeyUp={(event) => {
              if (cameraActive || whiteboardOpen) return;
              if (["F5", "F12"].includes(event.key) && !fullscreen) return;
              event.preventDefault();
              sendControl({ type: "key", key: event.key, code: event.code, down: false });
            }}
          />
          <canvas
            ref={overlayRef}
            className={`absolute inset-0 h-full w-full touch-none ${
              whiteboardOpen ? "cursor-crosshair" : "pointer-events-none"
            }`}
            onPointerDown={beginWhiteboard}
            onPointerMove={moveWhiteboard}
            onPointerUp={finishWhiteboard}
            onPointerCancel={finishWhiteboard}
            onContextMenu={(event) => event.preventDefault()}
          />
        </div>

        {/* HUD：实际帧率 / 延迟 / 码率，以及自动档位说明 */}
        <div className="pointer-events-none absolute left-4 top-4 flex flex-col gap-1">
          <div className="flex items-center gap-2 rounded-xl bg-black/50 px-3 py-1.5 font-mono text-[11px] text-white/90 backdrop-blur">
            <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
            <span>
              {screen.width || "—"}×{screen.height || "—"}
            </span>
            <span className="text-white/50">·</span>
            <span>{(screen.codec || "—").toUpperCase()}</span>
            <span className="text-white/50">·</span>
            <span>
              {hud.fps.toFixed(0)}/{profileRef.current.fps} FPS
            </span>
            <span className="text-white/50">·</span>
            <span>{hud.rtt !== null ? `${hud.rtt}ms` : "—"}</span>
            <span className="text-white/50">·</span>
            <span>{hud.mbps.toFixed(1)} Mbps</span>
          </div>
          {autoMode && profileNote ? (
            <div className="max-w-[420px] rounded-lg bg-brand-600/80 px-2.5 py-1 text-[11px] text-white backdrop-blur">
              {profileNote}
            </div>
          ) : null}
        </div>

        {pendingRemote && !receiving ? (
          <div className="absolute left-1/2 top-4 flex -translate-x-1/2 items-center gap-3 rounded-2xl border border-line bg-white/95 px-4 py-2.5 text-xs text-ink-700 shadow-float backdrop-blur">
            <Icon name="clipboard" size={16} className="text-brand-600" />
            <span>
              {t("The peer copied {count} items ({size})", { count: pendingRemote.count, size: formatSize(pendingRemote.totalBytes) })}
            </span>
            <button className="btn btn-primary btn-sm" onClick={() => void receiveRemoteClipboard(pendingRemote)}>
              {t("Receive")}
            </button>
            <button
              className="btn btn-ghost btn-sm"
              onClick={() => setPendingRemote(null)}
            >
              {t("Ignore")}
            </button>
          </div>
        ) : null}

        {receiving ? (
          <div className="absolute left-1/2 top-4 flex -translate-x-1/2 items-center gap-2 rounded-full bg-brand-600/90 px-4 py-2 text-xs text-white shadow-float backdrop-blur">
            <Icon name="download" size={14} />
            {t("Receiving the peer's clipboard files…")}
          </div>
        ) : null}

        <TransferDock compact autoHide className="absolute bottom-4 right-4" />

        {fullscreen ? (
          <button
            className="absolute right-4 top-4 rounded-lg bg-black/60 px-3 py-1 text-xs text-white"
            onClick={() => void document.exitFullscreen().catch(() => undefined)}
          >
            {t("Exit fullscreen")}
          </button>
        ) : null}
      </div>
    </div>
  );
}
