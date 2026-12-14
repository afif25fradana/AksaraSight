import React, { useState, useEffect, useRef } from 'react';
import { ScrollText, ChevronLeft, ChevronRight, Minus, Plus, Maximize2 } from 'lucide-react';
import type { DocumentItem } from '../../types';

export interface DocumentPreviewPanelProps {
  document: DocumentItem | null;
  onPageChange: (newPage: number) => void;
}

export const DocumentPreviewPanel: React.FC<DocumentPreviewPanelProps> = ({
  document,
  onPageChange,
}) => {
  const [zoomLevel, setZoomLevel] = useState<number>(100);
  const [imageLoadError, setImageLoadError] = useState(false);
  const [imageLoaded, setImageLoaded] = useState(false);
  const imgRef = useRef<HTMLImageElement | null>(null);

  useEffect(() => {
    setImageLoadError(false);
    if (imgRef.current && imgRef.current.complete && imgRef.current.naturalWidth > 0) {
      setImageLoaded(true);
    } else {
      setImageLoaded(false);
    }
  }, [document?.id, document?.currentPage, document?.previewImageUrl]);

  if (!document) {
    return (
      <section
        aria-label="Document preview empty"
        className="flex flex-col bg-[#272727] overflow-hidden h-full transition-colors"
      >
        <div className="h-12 px-4 border-b border-white/8 flex items-center justify-between shrink-0 bg-[#272727]">
          <h2 className="text-[14px] font-semibold text-[#F3F3F3]">Document Preview</h2>
        </div>
        <div className="h-11 px-3 flex items-center justify-between bg-white/[0.02] shrink-0 text-[#A6A6A6] text-[13px] select-none">
          <div className="flex items-center gap-1 opacity-50">
            <span className="h-7 px-2 flex items-center gap-1 font-medium text-[12.5px]">Previous</span>
            <span className="px-2 text-[12.5px] tabular-nums">0 of 0</span>
            <span className="h-7 px-2 flex items-center gap-1 font-medium text-[12.5px]">Next</span>
          </div>
          <div className="flex items-center gap-1 opacity-50">
            <span className="h-7 px-2 flex items-center font-medium text-[12.5px]">Fit</span>
          </div>
        </div>
        <div className="flex-1 m-2 p-6 bg-[#1C1C1C] rounded-md border border-white/[0.03] flex flex-col items-center justify-center text-center select-none min-h-0">
          <div className="w-12 h-12 rounded-full bg-white/[0.04] border border-white/8 flex items-center justify-center mb-3 text-[#A6A6A6]">
            <ScrollText className="w-6 h-6 text-[#A6A6A6]" aria-hidden="true" />
          </div>
          <p className="font-semibold text-[14px] text-[#F3F3F3] mb-1">No document selected</p>
          <p className="text-[12.5px] text-[#A6A6A6] max-w-xs leading-relaxed">
            Select any file from the queue to preview its contents
          </p>
        </div>
      </section>
    );
  }

  const currentPage = document.currentPage || 1;
  const totalPages = document.pages;

  return (
    <section
      aria-label="Document preview"
      className="flex flex-col bg-[#272727] overflow-hidden h-full transition-colors"
    >
      <div className="h-12 px-4 border-b border-white/8 flex items-center justify-between shrink-0 bg-[#272727]">
        <h2 className="text-[14px] font-semibold text-[#F3F3F3] truncate" title={document.name}>
          {document.name}
        </h2>
      </div>

      <div className="h-11 px-3 flex items-center justify-between bg-white/[0.02] shrink-0">
        <div className="flex items-center gap-1">
          <button
            disabled={currentPage <= 1}
            onClick={() => onPageChange(Math.max(1, currentPage - 1))}
            className="h-7 px-2.5 rounded-md hover:bg-white/[0.08] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-[#A6A6A6] active:scale-[0.96] transition-all duration-100 ease-tactile flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none"
            type="button"
            aria-label="Previous"
          >
            <ChevronLeft className="w-4 h-4 leading-none" aria-hidden="true" />
            <span>Previous</span>
          </button>

          <span className="text-[12.5px] tabular-nums font-medium px-1.5 text-[#F3F3F3] select-none" aria-live="polite">
            {currentPage} of {totalPages}
          </span>

          <button
            disabled={currentPage >= totalPages}
            onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
            className="h-7 px-2.5 rounded-md hover:bg-white/[0.08] hover:text-[#F3F3F3] disabled:opacity-30 disabled:hover:bg-transparent text-[#A6A6A6] active:scale-[0.96] transition-all duration-100 ease-tactile flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none"
            type="button"
            aria-label="Next"
          >
            <span>Next</span>
            <ChevronRight className="w-4 h-4 leading-none" aria-hidden="true" />
          </button>
        </div>

        <div className="flex items-center gap-1">
          <div className="inline-flex items-center rounded-md p-0.5 bg-white/[0.04] border border-white/8">
            <button
              onClick={() => setZoomLevel((prev) => Math.max(prev - 25, 50))}
              className="w-7 h-7 rounded-md hover:bg-white/[0.08] text-[#A6A6A6] hover:text-[#F3F3F3] active:scale-90 transition-all duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none"
              title="Zoom out"
              aria-label="Zoom out"
              type="button"
            >
              <Minus className="w-4 h-4 leading-none" aria-hidden="true" />
            </button>
            <span
              className="text-[12px] tabular-nums font-medium text-[#F3F3F3] px-1.5 min-w-[42px] text-center select-none"
              aria-label={`Current zoom level ${zoomLevel}%`}
            >
              {zoomLevel}%
            </span>
            <button
              onClick={() => setZoomLevel((prev) => Math.min(prev + 25, 200))}
              className="w-7 h-7 rounded-md hover:bg-white/[0.08] text-[#A6A6A6] hover:text-[#F3F3F3] active:scale-90 transition-all duration-100 ease-out flex items-center justify-center cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none"
              title="Zoom in"
              aria-label="Zoom in"
              type="button"
            >
              <Plus className="w-4 h-4 leading-none" aria-hidden="true" />
            </button>
          </div>

          <div className="w-px h-3.5 bg-white/10 mx-0.5" aria-hidden="true" />

          <button
            onClick={() => setZoomLevel(100)}
            className="h-7 px-2.5 rounded-md hover:bg-white/[0.08] text-[#A6A6A6] hover:text-[#F3F3F3] active:scale-90 transition-all duration-100 ease-out flex items-center gap-1 text-[12.5px] font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none"
            title="Fit"
            aria-label="Fit"
            type="button"
          >
            <Maximize2 className="w-3.5 h-3.5 leading-none" aria-hidden="true" />
            <span>Fit</span>
          </button>
        </div>
      </div>

      <div className="flex-1 m-2 p-2 bg-[#1C1C1C] rounded-md border border-white/[0.03] overflow-auto flex justify-center items-start min-h-0">
        <div
          style={{ transform: `scale(${zoomLevel / 100})`, transformOrigin: 'top center' }}
          className="transition-transform duration-150 w-full flex justify-center"
        >
          {document.previewImageUrl && !imageLoadError ? (
            <div className="w-full max-w-[560px] bg-[#1e1e1e] border border-white/10 rounded-md shadow-[0_4px_24px_rgba(0,0,0,0.5)] p-3 flex justify-center min-h-[300px] relative">
              {!imageLoaded && (
                <div
                  className="absolute inset-3 bg-white/[0.04] rounded-md flex items-center justify-center animate-pulse"
                  aria-hidden="true"
                >
                  <span className="text-2xs text-[#A6A6A6] font-mono">Rendering page...</span>
                </div>
              )}
              <img
                ref={imgRef}
                src={document.previewImageUrl}
                alt={`${document.name} page ${currentPage}`}
                className={`max-w-full h-auto object-contain rounded-md transition-opacity duration-200 ease-tactile ${
                  imageLoaded ? 'opacity-100' : 'opacity-0'
                }`}
                onLoad={() => setImageLoaded(true)}
                onError={() => setImageLoadError(true)}
              />
            </div>
          ) : (
            <div
              role="region"
              aria-label={`Document preview unavailable for ${document.name}`}
              className="w-full max-w-[480px] bg-[#1e1e1e] border border-white/10 rounded-md shadow-[0_4px_24px_rgba(0,0,0,0.5)] p-6 text-[#A6A6A6] text-xs text-center"
            >
              Preview raster could not be loaded.
            </div>
          )}
        </div>
      </div>
    </section>
  );
};
