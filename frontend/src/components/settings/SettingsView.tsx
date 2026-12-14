import React, { useState, useEffect } from 'react';
import { Download, FolderOpen, CheckCircle2, AlertTriangle, X, Cpu } from 'lucide-react';
import type {
  AppSettings,
  BackendKind,
  DownloadProgressEvent,
  DownloadSnapshot,
  DownloadTarget,
  HardwareHint,
  PromptMode,
} from '../../types';

export interface SettingsViewProps {
  settings: AppSettings;
  hardwareHint: HardwareHint | null;
  downloadSnapshot: DownloadSnapshot | null;
  progressByTarget: Partial<Record<DownloadTarget, DownloadProgressEvent>>;
  onSave: (next: AppSettings) => Promise<boolean>;
  onClose: () => void;
  onDownloadRuntime: (backend: BackendKind) => void;
  onDownloadVlm: () => void;
  onDownloadLayout: () => void;
  onCancelDownload: (target: DownloadTarget) => void;
  onOpenDataFolder: () => void;
  onOpenLogsFolder: () => void;
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  settings,
  hardwareHint,
  downloadSnapshot,
  progressByTarget,
  onSave,
  onClose,
  onDownloadRuntime,
  onDownloadVlm,
  onDownloadLayout,
  onCancelDownload,
  onOpenDataFolder,
  onOpenLogsFolder,
}) => {
  const [draft, setDraft] = useState<AppSettings>(settings);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  const runtimeInstalled = Boolean(downloadSnapshot?.runtime_installed?.[draft.backend]);
  const vlmInstalled = Boolean(downloadSnapshot?.vlm_installed);
  const layoutInstalled = Boolean(downloadSnapshot?.layout_installed);

  const runtimeProg = progressByTarget.runtime;
  const vlmProg = progressByTarget.vlm_model;
  const layoutProg = progressByTarget.layout_model;

  return (
    <div className="flex-1 overflow-y-auto p-6 bg-[#202020] text-[#F3F3F3]">
      <div className="max-w-3xl mx-auto space-y-6">
        <div className="flex items-center justify-between border-b border-white/8 pb-4">
          <div>
            <h2 className="text-lg font-semibold text-[#F3F3F3]">Settings</h2>
            <p className="text-xs text-[#A6A6A6]">
              Configure local inference runtime, model downloads, and OCR defaults
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onOpenDataFolder}
              className="h-8 px-3 rounded-md border border-white/10 bg-white/[0.04] hover:bg-white/[0.08] text-xs font-medium flex items-center gap-1.5 cursor-pointer"
            >
              <FolderOpen className="w-3.5 h-3.5 text-[#60CDFF]" aria-hidden="true" />
              <span>Data Folder</span>
            </button>
            <button
              type="button"
              onClick={onOpenLogsFolder}
              className="h-8 px-3 rounded-md border border-white/10 bg-white/[0.04] hover:bg-white/[0.08] text-xs font-medium flex items-center gap-1.5 cursor-pointer"
            >
              <FolderOpen className="w-3.5 h-3.5 text-[#60CDFF]" aria-hidden="true" />
              <span>Logs Folder</span>
            </button>
          </div>
        </div>

        <section className="rounded-lg bg-[#272727] border border-white/8 p-4 space-y-3">
          <div className="flex items-center justify-between">
            <h3 className="text-sm font-semibold">Compute Backend</h3>
            {hardwareHint && (
              <span className="text-xs text-[#A6A6A6] flex items-center gap-1.5">
                <Cpu className="w-3.5 h-3.5 text-[#60CDFF]" aria-hidden="true" />
                {hardwareHint.gpu_name
                  ? `${hardwareHint.gpu_name} (Driver ${hardwareHint.driver_version ?? 'unknown'}) · Recommended: ${hardwareHint.recommended_backend.toUpperCase()}`
                  : `Recommended: ${hardwareHint.recommended_backend.toUpperCase()}`}
              </span>
            )}
          </div>
          <div className="grid grid-cols-3 gap-2" role="radiogroup" aria-label="Compute Backend">
            {(['cuda', 'vulkan', 'cpu'] as BackendKind[]).map((b) => (
              <button
                key={b}
                type="button"
                role="radio"
                aria-checked={draft.backend === b}
                onClick={() => setDraft((prev) => ({ ...prev, backend: b }))}
                className={`h-9 rounded-md border text-xs font-semibold uppercase cursor-pointer transition-colors ${
                  draft.backend === b
                    ? 'bg-[#60CDFF]/15 border-[#60CDFF] text-[#60CDFF]'
                    : 'bg-white/[0.03] border-white/8 text-[#A6A6A6] hover:text-[#F3F3F3]'
                }`}
              >
                {b}
              </button>
            ))}
          </div>
        </section>

        <section className="rounded-lg bg-[#272727] border border-white/8 p-4 space-y-4">
          <h3 className="text-sm font-semibold">Managed Runtime & Model Weights</h3>

          <div className="flex items-center justify-between gap-4 border-b border-white/6 pb-3">
            <div className="min-w-0">
              <p className="text-xs font-semibold text-[#F3F3F3]">
                llama-server Runtime ({draft.backend.toUpperCase()})
              </p>
              <p className="text-2xs text-[#A6A6A6]">
                {runtimeProg
                  ? `${runtimeProg.stage} (${runtimeProg.percent.toFixed(1)}%)`
                  : runtimeInstalled
                    ? 'Installed & verified'
                    : 'Not installed'}
              </p>
            </div>
            {runtimeProg ? (
              <button
                type="button"
                onClick={() => onCancelDownload('runtime')}
                className="h-8 px-3 rounded-md bg-red-500/15 text-red-400 border border-red-500/30 text-xs font-semibold flex items-center gap-1 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Cancel</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => onDownloadRuntime(draft.backend)}
                className="h-8 px-3 rounded-md bg-[#60CDFF] hover:bg-[#4CC2FF] text-[#000000] text-xs font-semibold flex items-center gap-1.5 cursor-pointer"
              >
                {runtimeInstalled ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Verify / Reinstall</span>
                  </>
                ) : (
                  <>
                    <Download className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Download Runtime</span>
                  </>
                )}
              </button>
            )}
          </div>

          <div className="flex items-center justify-between gap-4 border-b border-white/6 pb-3">
            <div className="min-w-0">
              <p className="text-xs font-semibold text-[#F3F3F3]">PaddleOCR-VL-1.6-GGUF</p>
              <p className="text-2xs text-[#A6A6A6]">
                {vlmProg
                  ? `${vlmProg.stage} (${vlmProg.percent.toFixed(1)}%)`
                  : vlmInstalled
                    ? 'Installed (~1.8 GB)'
                    : 'Required for OCR inference'}
              </p>
            </div>
            {vlmProg ? (
              <button
                type="button"
                onClick={() => onCancelDownload('vlm_model')}
                className="h-8 px-3 rounded-md bg-red-500/15 text-red-400 border border-red-500/30 text-xs font-semibold flex items-center gap-1 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Cancel</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={onDownloadVlm}
                className="h-8 px-3 rounded-md bg-[#60CDFF] hover:bg-[#4CC2FF] text-[#000000] text-xs font-semibold flex items-center gap-1.5 cursor-pointer"
              >
                {vlmInstalled ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Installed</span>
                  </>
                ) : (
                  <>
                    <Download className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Download VLM</span>
                  </>
                )}
              </button>
            )}
          </div>

          <div className="flex items-center justify-between gap-4">
            <div className="min-w-0">
              <p className="text-xs font-semibold text-[#F3F3F3]">
                PP-DocLayoutV3 ONNX (Stage 1 Layout)
              </p>
              <p className="text-2xs text-[#A6A6A6]">
                {layoutProg
                  ? `${layoutProg.stage} (${layoutProg.percent.toFixed(1)}%)`
                  : downloadSnapshot?.layout_corrupt
                    ? `Corrupt: ${downloadSnapshot.layout_corrupt}`
                    : layoutInstalled
                      ? 'Installed (130 MB)'
                      : 'Optional (auto-falls back to single-stage OCR if absent)'}
              </p>
              {downloadSnapshot?.layout_corrupt && (
                <span className="inline-flex items-center gap-1 text-2xs text-amber-400 mt-1">
                  <AlertTriangle className="w-3 h-3" aria-hidden="true" />
                  Re-download to repair corrupt layout model
                </span>
              )}
            </div>
            {layoutProg ? (
              <button
                type="button"
                onClick={() => onCancelDownload('layout_model')}
                className="h-8 px-3 rounded-md bg-red-500/15 text-red-400 border border-red-500/30 text-xs font-semibold flex items-center gap-1 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Cancel</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={onDownloadLayout}
                className="h-8 px-3 rounded-md bg-white/[0.06] hover:bg-white/[0.12] border border-white/10 text-[#F3F3F3] text-xs font-semibold flex items-center gap-1.5 cursor-pointer"
              >
                <Download className="w-3.5 h-3.5 text-[#60CDFF]" aria-hidden="true" />
                <span>{layoutInstalled ? 'Verify Layout' : 'Download Layout'}</span>
              </button>
            )}
          </div>
        </section>

        <section className="rounded-lg bg-[#272727] border border-white/8 p-4 space-y-4">
          <h3 className="text-sm font-semibold">OCR Processing Defaults</h3>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
            <div>
              <label htmlFor="settings-dpi" className="block text-xs font-medium text-[#A6A6A6] mb-1.5">
                Rasterization DPI
              </label>
              <select
                id="settings-dpi"
                value={draft.dpi}
                onChange={(e) => setDraft((prev) => ({ ...prev, dpi: Number(e.target.value) }))}
                className="w-full h-9 px-3 rounded-md bg-[#202020] border border-white/10 text-xs text-[#F3F3F3]"
              >
                <option value={100}>100 DPI (Standard)</option>
                <option value={150}>150 DPI (High Detail)</option>
                <option value={200}>200 DPI (Ultra Sharp)</option>
              </select>
            </div>

            <div>
              <label htmlFor="settings-prompt" className="block text-xs font-medium text-[#A6A6A6] mb-1.5">
                Default Prompt Mode
              </label>
              <select
                id="settings-prompt"
                value={draft.prompt_mode}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, prompt_mode: e.target.value as PromptMode }))
                }
                className="w-full h-9 px-3 rounded-md bg-[#202020] border border-white/10 text-xs text-[#F3F3F3]"
              >
                <option value="text">Text & Document (OCR:)</option>
                <option value="table">Table Recognition</option>
                <option value="formula">Formula Recognition</option>
              </select>
            </div>
          </div>

          <label className="flex items-center justify-between gap-3 pt-2 border-t border-white/6 cursor-pointer">
            <div>
              <span className="text-xs font-semibold text-[#F3F3F3] block">
                Two-Stage Layout Detection (PP-DocLayoutV3)
              </span>
              <span className="text-2xs text-[#A6A6A6]">
                Detects reading order, tables, and formulas before VLM cropping (falls back gracefully if ONNX is not downloaded)
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.two_stage_layout}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, two_stage_layout: e.target.checked }))
              }
              className="w-4 h-4 accent-[#60CDFF]"
            />
          </label>
        </section>

        <div className="flex items-center justify-end gap-2 pt-2">
          <button
            type="button"
            onClick={onClose}
            className="h-9 px-4 rounded-md border border-white/10 bg-white/[0.04] hover:bg-white/[0.08] text-xs font-medium cursor-pointer"
          >
            Back to Workspace
          </button>
          <button
            type="button"
            onClick={() => onSave(draft)}
            className="h-9 px-4 rounded-md bg-[#60CDFF] hover:bg-[#4CC2FF] text-[#000000] text-xs font-semibold cursor-pointer"
          >
            Save Settings
          </button>
        </div>
      </div>
    </div>
  );
};
