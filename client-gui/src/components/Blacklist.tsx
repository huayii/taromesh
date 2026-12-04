import { useEffect, useState } from "react";

import { api } from "../api";
import type { AccessControl, BlacklistEntry, WhitelistEntry } from "../types";
import { Card } from "./ui";
import { t } from "../i18n";

type Message = (kind: "ok" | "error" | "info", text: string) => void;

/**
 * 访问控制：黑名单 / 白名单开关 + 两份名单的维护。
 *
 * 黑名单与白名单互斥：打开一个会自动关闭另一个；两个都关闭表示放行所有
 * Peer。默认黑名单开启。
 */
export default function Blacklist(props: { onMessage: Message }) {
  const [control, setControl] = useState<AccessControl>({
    blacklist_enabled: true,
    whitelist_enabled: false,
  });
  const [blacklist, setBlacklist] = useState<BlacklistEntry[]>([]);
  const [whitelist, setWhitelist] = useState<WhitelistEntry[]>([]);
  const [blackPeer, setBlackPeer] = useState("");
  const [blackReason, setBlackReason] = useState("");
  const [whitePeer, setWhitePeer] = useState("");
  const [whiteReason, setWhiteReason] = useState("");

  const reload = async () => {
    try {
      const [current, black, white] = await Promise.all([
        api.accessControl(),
        api.blacklist(),
        api.whitelist(),
      ]);
      setControl(current);
      setBlacklist(black.entries);
      setWhitelist(white.entries);
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  useEffect(() => {
    void reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const setMode = async (blacklistEnabled: boolean, whitelistEnabled: boolean) => {
    try {
      const next = await api.setAccessControl(blacklistEnabled, whitelistEnabled);
      setControl(next);
      props.onMessage("ok", next.whitelist_enabled ? t("Whitelist enabled (blacklist disabled)") : next.blacklist_enabled ? t("Blacklist enabled (whitelist disabled)") : t("Access control disabled"));
    } catch (error) {
      props.onMessage("error", String(error));
      await reload();
    }
  };

  const addBlack = async () => {
    try {
      await api.addBlacklist(blackPeer, blackReason);
      props.onMessage("ok", t("Added to the blacklist"));
      setBlackPeer("");
      setBlackReason("");
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const removeBlack = async (id: string) => {
    try {
      await api.removeBlacklist(id);
      props.onMessage("ok", t("Removed from the blacklist"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const addWhite = async () => {
    try {
      await api.addWhitelist(whitePeer, whiteReason);
      props.onMessage("ok", t("Added to the whitelist"));
      setWhitePeer("");
      setWhiteReason("");
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const removeWhite = async (id: string) => {
    try {
      await api.removeWhitelist(id);
      props.onMessage("ok", t("Removed from the whitelist"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  return (
    <>
      <Card
        title={t("Access Control")}
        hint={t("Only one list can be enabled at a time; the blacklist is enabled by default. The whitelist only allows listed peers to mesh with this node or publish services to it.")}
      >
        <div className="grid gap-3 md:grid-cols-2">
          <label
            className={`flex cursor-pointer items-start gap-3 rounded-xl border p-3 transition ${
              control.blacklist_enabled
                ? "border-rose-400/50 bg-bad-soft"
                : "border-line bg-muted"
            }`}
          >
            <input
              type="checkbox"
              className="mt-1"
              checked={control.blacklist_enabled}
              onChange={(event) =>
                void setMode(event.target.checked, false)
              }
            />
            <span>
              <span className="block text-sm font-medium text-ink-900">{t("Blacklist")}</span>
              <span className="mt-0.5 block text-xs text-ink-500">
                {t("Peers on the list cannot mesh with this node or publish services to it.")}
              </span>
            </span>
          </label>
          <label
            className={`flex cursor-pointer items-start gap-3 rounded-xl border p-3 transition ${
              control.whitelist_enabled
                ? "border-ok/30 bg-ok-soft"
                : "border-line bg-muted"
            }`}
          >
            <input
              type="checkbox"
              className="mt-1"
              checked={control.whitelist_enabled}
              onChange={(event) =>
                void setMode(false, event.target.checked)
              }
            />
            <span>
              <span className="block text-sm font-medium text-ink-900">{t("Whitelist")}</span>
              <span className="mt-0.5 block text-xs text-ink-500">
                {t("Only listed peers can mesh with this node; a Server node also only accepts publishes from the list.")}
              </span>
            </span>
          </label>
        </div>
        <p className="mt-3 text-xs text-ink-500">
          {t("Current policy:")}
          <span className="ml-1 font-medium text-ink-800">
            {control.whitelist_enabled
              ? t("Whitelist")
              : control.blacklist_enabled
                ? t("Blacklist")
                : t("Off (allow all)")}
          </span>
        </p>
        {control.whitelist_enabled && whitelist.length === 0 ? (
          <p className="mt-2 rounded-lg border border-amber-400/30 bg-warn/10 px-3 py-2 text-xs text-warn">
            {t("Whitelist is enabled but empty: all peers will be rejected. Add allowed Peer IDs first.")}
          </p>
        ) : null}
      </Card>

      <div className="mt-4 grid gap-4 xl:grid-cols-2">
        <Card
          title={t("Blacklist")}
          hint={t("Only applies in blacklist mode; disabling the blacklist keeps the list but stops blocking.")}
        >
          <div className="flex flex-wrap items-end gap-2">
            <div className="w-56">
              <label className="label">Peer ID</label>
              <input
                className="input font-mono"
                value={blackPeer}
                onChange={(event) => setBlackPeer(event.target.value.trim())}
                placeholder="peer_a"
              />
            </div>
            <div className="w-44">
              <label className="label">{t("Reason")}</label>
              <input
                className="input"
                value={blackReason}
                onChange={(event) => setBlackReason(event.target.value)}
                placeholder={t("Optional")}
              />
            </div>
            <button
              className="btn-primary"
              disabled={blackPeer.length === 0}
              onClick={() => void addBlack()}
            >
              {t("Add to blacklist")}
            </button>
          </div>

          {blacklist.length === 0 ? (
            <p className="mt-3 text-sm text-ink-400">{t("The blacklist is empty.")}</p>
          ) : (
            <ul className="mt-3 divide-y divide-line">
              {blacklist.map((entry) => (
                <li key={entry.peer_id} className="flex items-center gap-3 py-2">
                  <span className="font-mono text-sm text-ink-800">{entry.peer_id}</span>
                  <span className="text-xs text-ink-400">{entry.reason || "-"}</span>
                  <button
                    className="btn-danger ml-auto"
                    onClick={() => void removeBlack(entry.peer_id)}
                  >
                    {t("Remove")}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Card>

        <Card
          title={t("Whitelist")}
          hint={t("Only applies in whitelist mode: only listed peers may mesh; a Server node only accepts publishes from the list.")}
        >
          <div className="flex flex-wrap items-end gap-2">
            <div className="w-56">
              <label className="label">Peer ID</label>
              <input
                className="input font-mono"
                value={whitePeer}
                onChange={(event) => setWhitePeer(event.target.value.trim())}
                placeholder="peer_a"
              />
            </div>
            <div className="w-44">
              <label className="label">{t("Reason")}</label>
              <input
                className="input"
                value={whiteReason}
                onChange={(event) => setWhiteReason(event.target.value)}
                placeholder={t("Optional")}
              />
            </div>
            <button
              className="btn-primary"
              disabled={whitePeer.length === 0}
              onClick={() => void addWhite()}
            >
              {t("Add to whitelist")}
            </button>
          </div>

          {whitelist.length === 0 ? (
            <p className="mt-3 text-sm text-ink-400">{t("The whitelist is empty.")}</p>
          ) : (
            <ul className="mt-3 divide-y divide-line">
              {whitelist.map((entry) => (
                <li key={entry.peer_id} className="flex items-center gap-3 py-2">
                  <span className="font-mono text-sm text-ink-800">{entry.peer_id}</span>
                  <span className="text-xs text-ink-400">{entry.reason || "-"}</span>
                  <button
                    className="btn-danger ml-auto"
                    onClick={() => void removeWhite(entry.peer_id)}
                  >
                    {t("Remove")}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Card>
      </div>
    </>
  );
}
