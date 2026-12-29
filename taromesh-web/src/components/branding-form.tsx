"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import type { MyBranding } from "@/lib/types";

function logoSrc(raw: string): string {
  if (!raw) return "";
  return raw.startsWith("data:") ? raw : `data:image/png;base64,${raw}`;
}

export function BrandingForm({ initial }: { initial: MyBranding }) {
  const router = useRouter();
  const [form, setForm] = useState({
    name: initial.name,
    email: initial.email,
    phone: initial.phone,
    text: initial.text,
  });
  const [logo, setLogo] = useState(initial.branding.logo_base64);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");

  function update(key: keyof typeof form, value: string) {
    setForm((prev) => ({ ...prev, [key]: value }));
  }

  async function save(event: React.FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    setMessage("");
    try {
      const res = await fetch("/api/account/branding", {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(form),
      });
      const body = (await res.json().catch(() => ({}))) as { message?: string };
      if (!res.ok) setError(body.message || "保存失败");
      else {
        setMessage(body.message || "已保存");
        router.refresh();
      }
    } finally {
      setBusy(false);
    }
  }

  function onLogo(file: File) {
    if (file.size > 2 * 1024 * 1024) {
      setError("Logo 不能超过 2MB");
      return;
    }
    const reader = new FileReader();
    reader.onload = async () => {
      const dataUrl = String(reader.result ?? "");
      setBusy(true);
      setError("");
      try {
        const res = await fetch("/api/account/branding/logo", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ data: dataUrl }),
        });
        const body = (await res.json().catch(() => ({}))) as { message?: string };
        if (!res.ok) {
          setError(body.message || "上传失败");
        } else {
          setLogo(dataUrl);
          setMessage("Logo 已更新");
          router.refresh();
        }
      } finally {
        setBusy(false);
      }
    };
    reader.readAsDataURL(file);
  }

  const inputClass =
    "w-full rounded-lg border border-white/10 bg-white/5 px-3 py-2 text-sm text-white outline-none placeholder:text-slate-500 focus:border-brand-400";

  return (
    <div className="grid gap-6 lg:grid-cols-[1fr_320px]">
      <form onSubmit={save} className="card space-y-4 p-6">
        <div>
          <label className="mb-1.5 block text-sm text-slate-300">软件名称</label>
          <input
            value={form.name}
            onChange={(e) => update("name", e.target.value)}
            className={inputClass}
            placeholder={initial.defaults.name || "TaroMesh"}
          />
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <div>
            <label className="mb-1.5 block text-sm text-slate-300">支持邮箱</label>
            <input
              value={form.email}
              onChange={(e) => update("email", e.target.value)}
              className={inputClass}
                placeholder={initial.defaults.email || "support@taromesh.com"}
            />
          </div>
          <div>
            <label className="mb-1.5 block text-sm text-slate-300">支持电话</label>
            <input
              value={form.phone}
              onChange={(e) => update("phone", e.target.value)}
              className={inputClass}
              placeholder={initial.defaults.phone || "+86 …"}
            />
          </div>
        </div>
        <div>
          <label className="mb-1.5 block text-sm text-slate-300">介绍文案（关于页展示）</label>
          <textarea
            value={form.text}
            onChange={(e) => update("text", e.target.value)}
            rows={4}
            className={inputClass}
            placeholder={initial.defaults.text || "一句话介绍你的服务"}
          />
        </div>
        {error && <p className="text-sm text-rose-400">{error}</p>}
        {message && <p className="text-sm text-emerald-300">{message}</p>}
        <button type="submit" disabled={busy} className="btn-primary">
          {busy ? "保存中…" : "保存品牌信息"}
        </button>
      </form>

      <div className="card h-fit p-6">
        <h3 className="text-sm font-semibold text-white">Logo</h3>
        <p className="mt-1 text-xs text-slate-400">PNG / JPEG，≤ 2MB，建议 512×512。</p>
        <div className="mt-4 grid h-28 w-28 place-items-center overflow-hidden rounded-2xl border border-white/10 bg-white/5">
          {logoSrc(logo) ? (
            // eslint-disable-next-line @next/next/no-img-element
            <img src={logoSrc(logo)} alt="logo" className="h-full w-full object-contain" />
          ) : (
            <span className="text-xs text-slate-500">未上传</span>
          )}
        </div>
        <label className="btn-ghost mt-4 w-full cursor-pointer">
          上传 Logo
          <input
            type="file"
            accept="image/png,image/jpeg"
            className="hidden"
            onChange={(e) => {
              const file = e.target.files?.[0];
              if (file) onLogo(file);
            }}
          />
        </label>
      </div>
    </div>
  );
}
