import React, { useState, useEffect, useRef } from 'react';
import {
  ScrollText,
  ChevronLeft,
  ChevronRight,
  Minus,
  Plus,
  Maximize2,
  RotateCcw,
} from 'lucide-react';
import type { DocumentItem } from '../../types';

export type DocumentPreviewVariant = 'default' | 'compact' | 'expanded';

export interface DocumentPreviewPanelProps {
  document: DocumentItem | null;
  onPageChange: (newPage: number) => void;
  variant?: DocumentPreviewVariant;
  headerActions?: React.ReactNode;
}

export const DocumentPreviewPanel: React.FC<DocumentPreviewPanelProps> = ({
  document,
  onPageChange,
  variant = 'default',
  headerActions,
}) => {
  const [zoomLevel, setZoomLevel] = useState<number>(100);
  const [imageLoadError, setImageLoadError] = useState(false);
  const [imageLoaded, setImageLoaded] = useState(false);
  const [retryNonce, setRetryNonce] = useState(0);
  const imgRef = useRef<HTMLImageElement | null>(null);

  useEffect(() => {
    setImageLoadError(false);
    setRetryNonce(0);
    if (imgRef.current && imgRef.current.complete && imgRef.current.naturalWidth > 0) {
      setImageLoaded(true);
    } else {
      setImageLoaded(false);
    }
  }, [document?.id, document?.currentPage, document?.previewImageUrl, variant]);

  const effectivePreviewUrl =
    document?.previewImageUrl && retryNonce > 0
      ? `${document.previewImageUrl}${document.previewImageUrl.includes('?') ? '&' : '?'}retry=${retryNonce}`
      : document?.previewImageUrl;

  const handleRetryImage = () => {
    setImageLoadError(false);
    setImageLoaded(false);
    setRetryNonce((prev) => prev + 1);
  };

  const handleImageError = () => {
    console.warn('Preview image failed to load:', {
      docId: document?.id,
      page: document?.currentPage || 1,
      url: effectivePreviewUrl,
      retryNonce,
    });
    setImageLoadError(true);
  };

  if (!document) {
    return (
      <section
        aria-label="Document preview empty"
        className="flex flex-col bg-[#171717] overflow-hidden h-full transition-colors"
      >
        <div className="h-12 px-4 border-b border-white/[0.06] flex items-center justify-between shrink-0 bg-[#171717]">
          <h2 className="text-[14px] font-semibold text-[#F3F3F3]">Document Preview</h2>
          {headerActions}
        </div>
        <div className="h-11 px-3 flex items-center justify-between bg-[#171717] shrink-0 text-white/40 text-[13px] select-none">
          <div className="flex items-center gap-1 opacity-50">
            <span className="h-7 px-2 flex items-center gap-1 font-medium text-[12.5px]">Previous</span>
            <span className="px-2 text-[12.5px] tabular-nums">0 of 0</span>
            <span className="h-7 px-2 flex items-center gap-1 font-medium text-[12.5px]">Next</span>
          </div>
          <div className="flex items-center gap-1 opacity-50">
            <span className="h-7 px-2 flex items-center font-medium text-[12.5px]">Fit</span>
          </div>
        </div>
        <div className="flex-1 m-2 p-6 bg-[#121212] rounded-xl border border-white/[0.06] flex flex-col items-center justify-center text-center select-none min-h-0">
          <div className="w-12 h-12 rounded-full bg-[#1E1E1E] border border-white/[0.06] flex items-center justify-center mb-3 text-white/45">
            <ScrollText className="w-6 h-6" aria-hidden="true" />
          </div>
          <p className="font-semibold text-[14px] text-[#F3F3F3] mb-1">No document selected</p>
          <p className="text-[12.5px] text-white/50 max-w-xs leading-relaxed">
            Select any file from the queue to preview its contents
          </p>
        </div>
      </section>
    );
  }

  const currentPage = document.currentPage || 1;
  const totalPages = document.pages;
  const isCompact = variant === 'compact';
  const isExpanded = variant === 'expanded';

  if (isCompact) {
    return (
      <section
        aria-label="Document preview"
        className="flex flex-col bg-[#121212] overflow-hidden w-full"
      >
        <div className="h-9 px-3 border-b border-white/[0.06] flex items-center justify-between gap-1.5 shrink-0">
          <h2 className="text-xs font-medium text-white/60">Source</h2>
          {headerActions && <div className="flex items-center gap-0.5 shrink-0">{headerActions}</div>}
        </div>

        <div className="p-2.5 flex flex-col items-center justify-center bg-[#121212]">
          {effectivePreviewUrl && !imageLoadError ? (
            <div className="w-full rounded-lg flex justify-center min-h-[180px] relative overflow-hidden">
              {!imageLoaded && (
                <div
                  className="absolute inset-0 bg-white/[0.03] rounded-lg flex items-center justify-center animate-pulse"
                  aria-hidden="true"
                >
                  <span className="text-[11px] text-white/40 font-mono">Rendering...</span>
                </div>
              )}
              <img
                key={retryNonce}
                ref={imgRef}
                src={effectivePreviewUrl}
                alt={`${document.name} page ${currentPage}`}
                decoding="async"
                className={`max-w-full max-h-[300px] h-auto object-contain rounded-lg transition-opacity duration-200 ease-tactile ${
                  imageLoaded ? 'opacity-100' : 'opacity-0'
                }`}
                onLoad={() => setImageLoaded(true)}
                onError={handleImageError}
              />
            </div>
          ) : (
            <div
              role="region"
              aria-label={`Document preview unavailable for ${document.name}`}
              className="w-full min-h-[160px] bg-[#1E1E1E]/60 border border-white/[0.06] rounded-lg p-4 text-white/50 text-xs text-center flex flex-col items-center justify-center gap-2.5"
            >
              <span>Preview raster could not be loaded.</span>
              <button
                type="button"
                onClick={handleRetryImage}
                className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
              >
                <RotateCcw className="w-3 h-3" aria-hidden="true" />
                <span>Retry</span>
              </button>
            </div>
          )}
        </div>

        <div className="h-9 px-2 border-t border-white/[0.06] flex items-center justify-between shrink-0">
          <button
            disabled={currentPage <= 1}
            onClick={() => onPageChange(Math.max(1, currentPage - 1))}
            className="w-7 h-7 rounded-md hover:bg-white/[0.06] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/50 flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
            type="button"
            aria-label="Previous"
            title="Previous page"
          >
            <ChevronLeft className="w-4 h-4" aria-hidden="true" />
          </button>

          <span
            className="text-[11.5px] tabular-nums font-medium text-white/60 select-none"
            aria-live="polite"
          >
            {currentPage} / {totalPages}
          </span>

          <button
            disabled={currentPage >= totalPages}
            onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
            className="w-7 h-7 rounded-md hover:bg-white/[0.06] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/50 flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
            type="button"
            aria-label="Next"
            title="Next page"
          >
            <ChevronRight className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>
      </section>
    );
  }

  return (
    <section
      aria-label="Document preview"
      className={`flex flex-col overflow-hidden h-full transition-colors ${
        isExpanded ? 'bg-[#121212]' : 'bg-[#171717]'
      }`}
    >
      <div
        className={`h-12 px-4 border-b border-white/[0.06] flex items-center justify-between gap-2 shrink-0 ${
          isExpanded ? 'bg-[#121212]' : 'bg-[#171717]'
        }`}
      >
        <h2 className="text-[13.5px] font-medium text-[#F3F3F3] truncate" title={document.name}>
          {document.name}
        </h2>
        {headerActions && <div className="flex items-center gap-1 shrink-0">{headerActions}</div>}
      </div>

      {!isExpanded && (
        <div className="h-11 px-3 flex items-center justify-between border-b border-white/[0.06] shrink-0">
          <div className="flex items-center gap-1">
            <button
              disabled={currentPage <= 1}
              onClick={() => onPageChange(Math.max(1, currentPage - 1))}
              className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/60 active:scale-[0.96] transition-[color,background-color,border-color,transform] duration-100 ease-tactile flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              type="button"
              aria-label="Previous"
            >
              <ChevronLeft className="w-4 h-4 leading-none" aria-hidden="true" />
              <span>Previous</span>
            </button>

            <span className="text-[12.5px] tabular-nums font-medium px-1.5 text-[#E5E5E5] select-none" aria-live="polite">
              {currentPage} of {totalPages}
            </span>

            <button
              disabled={currentPage >= totalPages}
              onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
              className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/60 active:scale-[0.96] transition-[color,background-color,border-color,transform] duration-100 ease-tactile flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              type="button"
              aria-label="Next"
            >
              <span>Next</span>
              <ChevronRight className="w-4 h-4 leading-none" aria-hidden="true" />
            </button>
          </div>

          <div className="flex items-center gap-1">
            <div className="inline-flex items-center rounded-lg p-0.5 bg-[#1E1E1E] border border-white/[0.06]">
              <button
                disabled={zoomLevel <= 50}
                onClick={() => setZoomLevel((prev) => Math.max(prev - 25, 50))}
                className="w-7 h-7 rounded-md hover:bg-white/[0.06] text-white/60 hover:text-[#F3F3F3] disabled:opacity-30 disabled:cursor-not-allowed disabled:hover:bg-transparent active:scale-90 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                title="Zoom out"
                aria-label="Zoom out"
                type="button"
              >
                <Minus className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>
              <span
                className="text-[12px] tabular-nums font-medium text-[#E5E5E5] px-1.5 min-w-[42px] text-center select-none"
                aria-label={`Current zoom level ${zoomLevel}%`}
              >
                {zoomLevel}%
              </span>
              <button
                disabled={zoomLevel >= 200}
                onClick={() => setZoomLevel((prev) => Math.min(prev + 25, 200))}
                className="w-7 h-7 rounded-md hover:bg-white/[0.06] text-white/60 hover:text-[#F3F3F3] disabled:opacity-30 disabled:cursor-not-allowed disabled:hover:bg-transparent active:scale-90 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                title="Zoom in"
                aria-label="Zoom in"
                type="button"
              >
                <Plus className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>
            </div>

            <div className="w-px h-3.5 bg-white/[0.08] mx-0.5" aria-hidden="true" />

            <button
              onClick={() => setZoomLevel(100)}
              className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] text-white/60 hover:text-[#F3F3F3] active:scale-90 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              title="Fit"
              aria-label="Fit"
              type="button"
            >
              <Maximize2 className="w-3.5 h-3.5 leading-none" aria-hidden="true" />
              <span>Fit</span>
            </button>
          </div>
        </div>
      )}

      <div className="relative flex-1 min-h-0 flex flex-col overflow-hidden bg-[#121212]">
        <div
          className={`flex-1 p-4 bg-[#121212] overflow-auto overscroll-contain min-h-0 ${isExpanded ? 'pb-20' : ''}`}
        >
          <div
            style={{ width: `${zoomLevel}%` }}
            className="mx-auto transition-[width] duration-150 flex justify-center"
          >
            {effectivePreviewUrl && !imageLoadError ? (
              <div
                className={`w-full bg-[#171717] border border-white/[0.06] rounded-xl shadow-card p-3 flex justify-center min-h-[300px] relative ${
                  isExpanded || zoomLevel > 100 ? '' : 'max-w-[560px]'
                }`}
              >
                {!imageLoaded && (
                  <div
                    className="absolute inset-3 bg-white/[0.03] rounded-lg flex items-center justify-center animate-pulse"
                    aria-hidden="true"
                  >
                    <span className="text-2xs text-white/45 font-mono">Rendering page...</span>
                  </div>
                )}
                <img
                  key={retryNonce}
                  ref={imgRef}
                  src={effectivePreviewUrl}
                  alt={`${document.name} page ${currentPage}`}
                  decoding="async"
                  className={`max-w-full h-auto object-contain rounded-lg transition-opacity duration-200 ease-tactile ${
                    imageLoaded ? 'opacity-100' : 'opacity-0'
                  }`}
                  onLoad={() => setImageLoaded(true)}
                  onError={handleImageError}
                />
              </div>
            ) : (
              <div
                role="region"
                aria-label={`Document preview unavailable for ${document.name}`}
                className="w-full max-w-[480px] bg-[#1E1E1E]/60 border border-white/[0.06] rounded-xl p-6 text-white/55 text-xs text-center flex flex-col items-center gap-3"
              >
                <span>Preview raster could not be loaded.</span>
                <button
                  type="button"
                  onClick={handleRetryImage}
                  className="h-7 px-3 rounded-md hover:bg-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                >
                  <RotateCcw className="w-3.5 h-3.5" aria-hidden="true" />
                  <span>Retry</span>
                </button>
              </div>
            )}
          </div>
        </div>

        {isExpanded && (
          <div className="pointer-events-none absolute inset-x-0 bottom-4 z-20 flex justify-center px-3">
            <div
              role="toolbar"
              aria-label="Document preview controls"
              className="pointer-events-auto inline-flex items-center gap-0.5 h-10 px-1.5 rounded-full bg-[#1E1E1E]/92 backdrop-blur-md border border-white/[0.10] shadow-dock"
            >
              <button
                disabled={currentPage <= 1}
                onClick={() => onPageChange(Math.max(1, currentPage - 1))}
                className="w-7 h-7 rounded-full hover:bg-white/[0.08] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/65 active:scale-[0.94] transition-[color,background-color,border-color,transform] duration-100 ease-tactile flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                type="button"
                aria-label="Previous"
                title="Previous page"
              >
                <ChevronLeft className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>

              <span
                className="text-[12px] tabular-nums font-medium px-1.5 text-[#E5E5E5] select-none whitespace-nowrap"
                aria-live="polite"
              >
                {currentPage} / {totalPages}
              </span>

              <button
                disabled={currentPage >= totalPages}
                onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
                className="w-7 h-7 rounded-full hover:bg-white/[0.08] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-white/65 active:scale-[0.94] transition-[color,background-color,border-color,transform] duration-100 ease-tactile flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                type="button"
                aria-label="Next"
                title="Next page"
              >
                <ChevronRight className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>

              <div className="w-px h-4 bg-white/[0.10] mx-1" aria-hidden="true" />

              <button
                disabled={zoomLevel <= 50}
                onClick={() => setZoomLevel((prev) => Math.max(prev - 25, 50))}
                className="w-7 h-7 rounded-full hover:bg-white/[0.08] text-white/65 hover:text-[#F3F3F3] disabled:opacity-30 disabled:cursor-not-allowed disabled:hover:bg-transparent active:scale-90 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                title="Zoom out"
                aria-label="Zoom out"
                type="button"
              >
                <Minus className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>

              <span
                className="text-[12px] tabular-nums font-medium text-[#E5E5E5] px-1 min-w-[40px] text-center select-none"
                aria-label={`Current zoom level ${zoomLevel}%`}
              >
                {zoomLevel}%
              </span>

              <button
                disabled={zoomLevel >= 200}
                onClick={() => setZoomLevel((prev) => Math.min(prev + 25, 200))}
                className="w-7 h-7 rounded-full hover:bg-white/[0.08] text-white/65 hover:text-[#F3F3F3] disabled:opacity-30 disabled:cursor-not-allowed disabled:hover:bg-transparent active:scale-90 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                title="Zoom in"
                aria-label="Zoom in"
                type="button"
              >
                <Plus className="w-4 h-4 leading-none" aria-hidden="true" />
              </button>

              <div className="w-px h-4 bg-white/[0.10] mx-1" aria-hidden="true" />

              <button
                onClick={() => setZoomLevel(100)}
                className="h-7 px-2.5 rounded-full hover:bg-white/[0.08] text-white/65 hover:text-[#F3F3F3] active:scale-95 transition-[color,background-color,border-color,transform] duration-100 ease-out flex items-center gap-1 text-[12px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none whitespace-nowrap"
                title="Fit"
                aria-label="Fit"
                type="button"
              >
                <Maximize2 className="w-3.5 h-3.5 leading-none" aria-hidden="true" />
                <span>Fit</span>
              </button>
            </div>
          </div>
        )}
      </div>
    </section>
  );
};
