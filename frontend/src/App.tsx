import React, { useState, useCallback, useEffect, useMemo, useRef } from 'react';
import { Columns2, Eye, Maximize2, Plus, Upload, X } from 'lucide-react';
import { Sidebar, type SidebarTab } from './components/workspace/Sidebar';
import { IntakeView } from './components/workspace/IntakeView';
import { DocumentPreviewPanel } from './components/workspace/DocumentPreviewPanel';
import { ExtractedTextPanel } from './components/workspace/ExtractedTextPanel';
import { SettingsView } from './components/settings/SettingsView';
import { SetupView } from './components/setup/SetupView';
import { ToastContainer } from './components/common/ToastContainer';
import { ToastProvider, useToastContext } from './context/ToastContext';
import { useSettings } from './hooks/useSettings';
import { useDownloads } from './hooks/useDownloads';
import { useServerStatus } from './hooks/useServerStatus';
import { useExtractionQueue } from './hooks/useExtractionQueue';
import { useFocusTrap } from './hooks/useFocusTrap';
import { openDataFolder, openLogsFolder } from './ipc/commands';
import type { DownloadTarget, PromptMode } from './types';

type PreviewMode = 'card' | 'split' | 'lightbox';

const MemoizedSidebar = React.memo(Sidebar);
const MemoizedDocumentPreviewPanel = React.memo(DocumentPreviewPanel);
const MemoizedExtractedTextPanel = React.memo(ExtractedTextPanel);

function AppContent() {
  const [currentTab, setCurrentTab] = useState<SidebarTab>('workspace');
  const [isSidebarCollapsed, setIsSidebarCollapsed] = useState<boolean>(false);
  const [previewMode, setPreviewMode] = useState<PreviewMode>('card');
  const { toast } = useToastContext();

  const {
    settings,
    hardwareHint,
    hardwareError,
    isLoading: isSettingsLoading,
    saveError,
    clearSaveError,
    isDetectingHardware,
    handleSaveSettings,
    handleDpiChange,
    handleRedetectHardware,
  } = useSettings();

  const [selectedPromptMode, setSelectedPromptMode] = useState<PromptMode>(settings.prompt_mode);
  const hasSeededPromptModeRef = useRef(false);
  const prevSettingsPromptModeRef = useRef<PromptMode | null>(null);

  useEffect(() => {
    if (isSettingsLoading) return;
    if (!hasSeededPromptModeRef.current) {
      hasSeededPromptModeRef.current = true;
      prevSettingsPromptModeRef.current = settings.prompt_mode;
      setSelectedPromptMode(settings.prompt_mode);
      return;
    }
    if (
      prevSettingsPromptModeRef.current !== null &&
      prevSettingsPromptModeRef.current !== settings.prompt_mode
    ) {
      prevSettingsPromptModeRef.current = settings.prompt_mode;
      setSelectedPromptMode(settings.prompt_mode);
    } else {
      prevSettingsPromptModeRef.current = settings.prompt_mode;
    }
  }, [isSettingsLoading, settings.prompt_mode]);

  const handlePromptModeChange = useCallback((mode: PromptMode) => {
    hasSeededPromptModeRef.current = true;
    setSelectedPromptMode(mode);
  }, []);

  const {
    snapshot: downloadSnapshot,
    isInitialLoading: isDownloadsInitialLoading,
    progressByTarget,
    errorByTarget,
    startingByTarget,
    speedByTarget,
    batchState,
    refreshStatus: refreshDownloads,
    startRuntimeDownload,
    startVlmDownload,
    startLayoutDownload,
    startBatchDownload,
    cancelBatchDownload,
    handleCancelDownload,
  } = useDownloads();

  const activeBackend = isSettingsLoading
    ? (downloadSnapshot?.active_backend ?? settings.backend)
    : settings.backend;
  const isMissingRequiredArtifacts = Boolean(
    downloadSnapshot &&
      (!downloadSnapshot.runtime_installed[activeBackend] ||
        !downloadSnapshot.vlm_installed ||
        Boolean(downloadSnapshot.vlm_corrupt))
  );
  const isInitialStatusLoading = isDownloadsInitialLoading || isSettingsLoading;
  const [setupMode, setSetupMode] = useState<'auto' | 'open' | 'dismissed'>('auto');

  useEffect(() => {
    if (isInitialStatusLoading) return;
    setSetupMode((prev) =>
      prev === 'auto' ? (isMissingRequiredArtifacts ? 'open' : 'dismissed') : prev
    );
  }, [isInitialStatusLoading, isMissingRequiredArtifacts]);

  const isSetupVisible =
    setupMode === 'open' ||
    (setupMode === 'auto' && !isInitialStatusLoading && isMissingRequiredArtifacts);

  const {
    documents,
    selectedDocId,
    setSelectedDocId,
    selectedDocument,
    runningJobDocId,
    isDragOver,
    handleOpenFilesDialog,
    handlePageChange,
    handleRunDocumentExtraction,
    handleCancelExtraction,
    handleRemoveDoc,
    handleClearFinished,
    handleExportDocument,
  } = useExtractionQueue(settings.dpi);

  const { serverStatus, transitionState, isTransitioning, isEngineOnline, handleToggleServer } =
    useServerStatus(runningJobDocId);

  const closeLightbox = useCallback(() => {
    setPreviewMode('card');
  }, []);

  const openLightbox = useCallback(() => {
    setPreviewMode('lightbox');
  }, []);

  const openSplit = useCallback(() => {
    setPreviewMode('split');
  }, []);

  const isLightboxOpen =
    currentTab === 'workspace' && selectedDocument !== null && previewMode === 'lightbox';
  const lightboxRef = useFocusTrap<HTMLDivElement>(isLightboxOpen, closeLightbox);
  const lightboxBackdropMouseDownRef = useRef(false);

  useEffect(() => {
    if (selectedDocument === null && previewMode !== 'card') {
      setPreviewMode('card');
    }
  }, [selectedDocument, previewMode]);

  const handleTabChange = useCallback(
    (nextTab: SidebarTab) => {
      setSetupMode('dismissed');
      setCurrentTab(nextTab);
      if (nextTab !== 'workspace') {
        setPreviewMode((prev) => (prev === 'lightbox' ? 'card' : prev));
      }
      if (nextTab === 'settings') {
        refreshDownloads();
      }
    },
    [refreshDownloads]
  );

  const handleOpenSetup = useCallback(() => {
    setCurrentTab('workspace');
    setSetupMode('open');
  }, []);

  const handleContinueToWorkspace = useCallback(() => {
    setSetupMode('dismissed');
    setCurrentTab('workspace');
  }, []);

  const handleDownloadAllMissing = useCallback(() => {
    if (!downloadSnapshot) return;
    const targetBackend = activeBackend;
    const missing: DownloadTarget[] = [];
    if (!downloadSnapshot.runtime_installed[targetBackend]) {
      missing.push('runtime');
    }
    if (!downloadSnapshot.vlm_installed || downloadSnapshot.vlm_corrupt) {
      missing.push('vlm_model');
    }
    if (!downloadSnapshot.layout_installed || downloadSnapshot.layout_corrupt) {
      missing.push('layout_model');
    }
    if (missing.length > 0) {
      startBatchDownload(missing, targetBackend);
    }
  }, [activeBackend, downloadSnapshot, startBatchDownload]);

  const handleRetryDownloads = useCallback(() => {
    void refreshDownloads(false, true);
  }, [refreshDownloads]);

  const handleToggleSidebar = useCallback(() => {
    setIsSidebarCollapsed((prev) => !prev);
  }, []);

  const handleNewDocument = useCallback(() => {
    setSetupMode('dismissed');
    setSelectedDocId(null);
    setPreviewMode('card');
    setCurrentTab('workspace');
  }, [setSelectedDocId]);

  const handleSelectDoc = useCallback(
    (id: string) => {
      const target = documents.find((d) => d.id === id);
      if (target && target.status !== 'Not extracted') {
        hasSeededPromptModeRef.current = true;
        setSelectedPromptMode(target.promptMode);
      }
      setSetupMode('dismissed');
      setSelectedDocId(id);
      setCurrentTab('workspace');
    },
    [documents, setSelectedDocId]
  );

  const handleRetryDoc = useCallback(
    (id: string) => {
      const target = documents.find((d) => d.id === id);
      void handleRunDocumentExtraction(id, target?.promptMode ?? selectedPromptMode, settings.dpi);
    },
    [documents, handleRunDocumentExtraction, selectedPromptMode, settings.dpi]
  );

  const handleOpenSettings = useCallback(() => {
    handleTabChange('settings');
  }, [handleTabChange]);

  const handleCloseSettings = useCallback(() => {
    handleTabChange('workspace');
  }, [handleTabChange]);

  const handleOpenLogs = useCallback(async () => {
    try {
      await openLogsFolder();
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [toast]);

  const handleOpenData = useCallback(async () => {
    try {
      await openDataFolder();
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [toast]);

  const hasSelectedDocument = selectedDocument !== null;

  const toolbarTrailing = useMemo(
    () =>
      hasSelectedDocument ? (
        <>
          {previewMode !== 'split' && (
            <button
              type="button"
              onClick={openLightbox}
              aria-label="Preview source document"
              className="@[920px]:hidden h-8 px-2.5 rounded-md bg-white/[0.05] hover:bg-white/[0.08] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
            >
              <Eye className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
              <span>Preview</span>
            </button>
          )}
          <button
            type="button"
            onClick={handleNewDocument}
            aria-label="New document"
            className="h-8 px-2.5 rounded-md hover:bg-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
          >
            <Plus className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
            <span>New</span>
          </button>
        </>
      ) : null,
    [hasSelectedDocument, previewMode, openLightbox, handleNewDocument]
  );

  const splitHeaderActions = useMemo(
    () => (
      <button
        type="button"
        onClick={closeLightbox}
        className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
      >
        <X className="w-3.5 h-3.5" aria-hidden="true" />
        <span>Exit Split</span>
      </button>
    ),
    [closeLightbox]
  );

  const compactHeaderActions = useMemo(
    () => (
      <>
        <button
          type="button"
          onClick={openSplit}
          aria-label="Split view"
          title="Split view"
          className="w-7 h-7 rounded-md text-white/55 hover:text-[#F3F3F3] hover:bg-white/[0.06] flex items-center justify-center cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
        >
          <Columns2 className="w-3.5 h-3.5" aria-hidden="true" />
        </button>
        <button
          type="button"
          onClick={openLightbox}
          aria-label="Open preview lightbox"
          title="Expand preview"
          className="w-7 h-7 rounded-md text-white/55 hover:text-[#F3F3F3] hover:bg-white/[0.06] flex items-center justify-center cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
        >
          <Maximize2 className="w-3.5 h-3.5" aria-hidden="true" />
        </button>
      </>
    ),
    [openSplit, openLightbox]
  );

  const sidePreview = useMemo(
    () =>
      selectedDocument ? (
        <aside
          aria-label="Source document preview"
          className="hidden @[920px]:flex w-[264px] shrink-0 sticky top-6 self-start flex-col bg-[#121212] border border-white/[0.06] focus-within:border-[#2563EB]/60 rounded-xl shadow-card overflow-hidden"
        >
          <MemoizedDocumentPreviewPanel
            variant="compact"
            document={selectedDocument}
            onPageChange={handlePageChange}
            headerActions={compactHeaderActions}
          />
        </aside>
      ) : undefined,
    [selectedDocument, handlePageChange, compactHeaderActions]
  );

  const lightboxHeaderActions = useMemo(
    () => (
      <button
        type="button"
        onClick={closeLightbox}
        aria-label="Close preview"
        className="h-7 px-2.5 rounded-md hover:bg-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
      >
        <X className="w-3.5 h-3.5" aria-hidden="true" />
        <span>Close</span>
      </button>
    ),
    [closeLightbox]
  );

  return (
    <div className="bg-[#171717] text-[#F3F3F3] antialiased h-screen overflow-hidden flex flex-row font-sans text-[14px] select-text relative">
      <div className="flex flex-row flex-1 min-w-0 min-h-0" inert={isLightboxOpen}>
        <a
          href="#main-content"
          onClick={(e) => {
            e.preventDefault();
            document.getElementById('main-content')?.focus();
          }}
          className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-40 focus:px-3 focus:py-1.5 focus:rounded-md focus:bg-[#2563EB] focus:text-white focus:font-semibold focus:text-[13px] focus:shadow-xs focus:outline-none focus:ring-2 focus:ring-[#3B82F6]/60"
        >
          Skip to main content
        </a>

        <MemoizedSidebar
        activeTab={currentTab}
        isCollapsed={isSidebarCollapsed}
        documents={documents}
        selectedDocId={selectedDocId}
        serverStatus={serverStatus}
        backend={settings.backend}
        isExtracting={runningJobDocId !== null}
        isTransitioning={isTransitioning}
        transitionState={transitionState}
        onSelectTab={handleTabChange}
        onToggleCollapse={handleToggleSidebar}
        onNewDocument={handleNewDocument}
        onSelectDoc={handleSelectDoc}
        onClearFinished={handleClearFinished}
        onRetryDoc={handleRetryDoc}
        onRemoveDoc={handleRemoveDoc}
        onCancelWait={handleCancelExtraction}
        onToggleServer={handleToggleServer}
        onOpenLogsFolder={handleOpenLogs}
      />

      <main
        id="main-content"
        tabIndex={-1}
        aria-label="AksaraSight Workspace"
        className="flex-1 min-w-0 min-h-0 flex flex-col overflow-hidden relative focus:outline-none"
      >
        {currentTab === 'settings' ? (
          <div
            id="view-settings"
            aria-label="Settings View"
            className="relative z-10 flex-1 min-h-0 overflow-hidden flex flex-col animate-fade-in"
          >
            <SettingsView
              settings={settings}
              hardwareHint={hardwareHint}
              hardwareError={hardwareError}
              downloadSnapshot={downloadSnapshot}
              progressByTarget={progressByTarget}
              errorByTarget={errorByTarget}
              startingByTarget={startingByTarget}
              speedByTarget={speedByTarget}
              saveError={saveError}
              onClearSaveError={clearSaveError}
              isDetectingHardware={isDetectingHardware}
              onRedetectHardware={handleRedetectHardware}
              onSave={handleSaveSettings}
              onClose={handleCloseSettings}
              onDownloadRuntime={startRuntimeDownload}
              onDownloadVlm={startVlmDownload}
              onDownloadLayout={startLayoutDownload}
              onCancelDownload={handleCancelDownload}
              onRetryDownloads={handleRetryDownloads}
              onOpenDataFolder={handleOpenData}
              onOpenLogsFolder={handleOpenLogs}
            />
          </div>
        ) : isInitialStatusLoading ? (
          <div
            id="view-loading"
            aria-busy="true"
            className="flex-1 min-w-0 min-h-0 bg-[#171717]"
          />
        ) : isSetupVisible ? (
          <div
            id="view-setup"
            className="relative z-10 flex-1 min-w-0 min-h-0 overflow-hidden flex flex-col animate-fade-in"
          >
            <SetupView
              settings={settings}
              hardwareHint={hardwareHint}
              downloadSnapshot={downloadSnapshot}
              progressByTarget={progressByTarget}
              errorByTarget={errorByTarget}
              startingByTarget={startingByTarget}
              speedByTarget={speedByTarget}
              batchState={batchState}
              onDownloadAll={handleDownloadAllMissing}
              onCancelAll={cancelBatchDownload}
              onDownloadRuntime={startRuntimeDownload}
              onDownloadVlm={startVlmDownload}
              onDownloadLayout={startLayoutDownload}
              onCancelDownload={handleCancelDownload}
              onRetryStatus={handleRetryDownloads}
              onContinueToWorkspace={handleContinueToWorkspace}
              onOpenSettings={handleOpenSettings}
            />
          </div>
        ) : (
          <div
            id="view-workspace"
            aria-label="Workspace View"
            className="@container flex-1 min-w-0 min-h-0 flex flex-col bg-[#171717] overflow-hidden relative z-10 animate-fade-in"
          >
            {selectedDocument === null ? (
              <IntakeView
                selectedPromptMode={selectedPromptMode}
                selectedDpi={settings.dpi}
                isDragOver={isDragOver}
                isEngineOnline={isEngineOnline}
                isTransitioning={isTransitioning || serverStatus?.status === 'STARTING'}
                isMissingRequiredArtifacts={isMissingRequiredArtifacts}
                onOpenSetup={handleOpenSetup}
                onPromptModeChange={handlePromptModeChange}
                onDpiChange={handleDpiChange}
                onOpenFilesDialog={handleOpenFilesDialog}
                onStartEngine={handleToggleServer}
              />
            ) : previewMode === 'split' ? (
              <div className="flex-1 min-w-0 min-h-0 flex flex-col @[920px]:flex-row gap-2 p-2 overflow-hidden bg-[#121212]">
                <div className="flex-1 min-w-0 min-h-0 bg-[#121212] rounded-xl border border-white/[0.06] overflow-hidden flex flex-col">
                  <MemoizedDocumentPreviewPanel
                    variant="expanded"
                    document={selectedDocument}
                    onPageChange={handlePageChange}
                    headerActions={splitHeaderActions}
                  />
                </div>
                <div className="flex-1 min-w-0 min-h-0 bg-[#171717] rounded-xl border border-white/[0.06] overflow-hidden flex flex-col">
                  <MemoizedExtractedTextPanel
                    document={selectedDocument}
                    runningJobDocId={runningJobDocId}
                    isEngineOnline={isEngineOnline}
                    isTransitioning={isTransitioning || serverStatus?.status === 'STARTING'}
                    isMissingRequiredArtifacts={isMissingRequiredArtifacts}
                    onOpenSetup={handleOpenSetup}
                    selectedDpi={settings.dpi}
                    promptMode={selectedPromptMode}
                    onPromptModeChange={handlePromptModeChange}
                    toolbarTrailing={toolbarTrailing}
                    onDpiChange={handleDpiChange}
                    onStartEngine={handleToggleServer}
                    onOpenSettings={handleOpenSettings}
                    onExportDocument={handleExportDocument}
                    onRunDocumentExtraction={handleRunDocumentExtraction}
                    onCancelExtraction={handleCancelExtraction}
                  />
                </div>
              </div>
            ) : (
              <div className="flex-1 min-w-0 min-h-0 flex flex-col bg-[#171717] overflow-hidden">
                <MemoizedExtractedTextPanel
                  document={selectedDocument}
                  runningJobDocId={runningJobDocId}
                  isEngineOnline={isEngineOnline}
                  isTransitioning={isTransitioning || serverStatus?.status === 'STARTING'}
                  isMissingRequiredArtifacts={isMissingRequiredArtifacts}
                  onOpenSetup={handleOpenSetup}
                  selectedDpi={settings.dpi}
                  promptMode={selectedPromptMode}
                  onPromptModeChange={handlePromptModeChange}
                  toolbarTrailing={toolbarTrailing}
                  sidePreview={sidePreview}
                  onDpiChange={handleDpiChange}
                  onStartEngine={handleToggleServer}
                  onOpenSettings={handleOpenSettings}
                  onExportDocument={handleExportDocument}
                  onRunDocumentExtraction={handleRunDocumentExtraction}
                  onCancelExtraction={handleCancelExtraction}
                />
              </div>
            )}
          </div>
        )}
      </main>
      </div>

      {isLightboxOpen && selectedDocument && (
        <div
          className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4 animate-modal-backdrop"
          onMouseDown={(e) => {
            lightboxBackdropMouseDownRef.current = e.target === e.currentTarget;
          }}
          onClick={(e) => {
            const startedOnBackdrop = lightboxBackdropMouseDownRef.current;
            lightboxBackdropMouseDownRef.current = false;
            if (startedOnBackdrop && e.target === e.currentTarget) {
              closeLightbox();
            }
          }}
        >
          <div
            ref={lightboxRef}
            role="dialog"
            aria-modal="true"
            aria-label={`Document preview: ${selectedDocument.name}`}
            tabIndex={-1}
            className="w-full max-w-5xl h-[90vh] bg-[#121212] border border-white/[0.08] rounded-xl overflow-hidden flex flex-col shadow-modal animate-modal-window focus:outline-none"
          >
            <MemoizedDocumentPreviewPanel
              variant="expanded"
              document={selectedDocument}
              onPageChange={handlePageChange}
              headerActions={lightboxHeaderActions}
            />
          </div>
        </div>
      )}

      {isDragOver && (selectedDocument !== null || currentTab === 'settings') && (
        <div
          aria-hidden="true"
          className="pointer-events-none fixed inset-0 z-40 m-3 rounded-xl border-2 border-dashed border-[#2563EB] bg-[#2563EB]/10 flex items-center justify-center"
        >
          <div className="px-5 py-3 rounded-xl bg-[#121212]/95 border border-white/[0.10] text-[#F3F3F3] flex items-center gap-2.5 shadow-lg">
            <Upload className="w-5 h-5 text-[#3B82F6]" aria-hidden="true" />
            <span className="text-[14px] font-medium">Drop PDF or image files to add to Recents</span>
          </div>
        </div>
      )}

      <ToastContainer />
    </div>
  );
}

export function App() {
  return (
    <ToastProvider>
      <AppContent />
    </ToastProvider>
  );
}

export default App;
