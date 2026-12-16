import React, { useState, useCallback } from 'react';
import { NavRail, type NavRailTab } from './components/workspace/NavRail';
import { TopNavBar } from './components/workspace/TopNavBar';
import { BottomStatusBar } from './components/workspace/BottomStatusBar';
import { FileQueuePanel } from './components/workspace/FileQueuePanel';
import { DocumentPreviewPanel } from './components/workspace/DocumentPreviewPanel';
import { ExtractedTextPanel } from './components/workspace/ExtractedTextPanel';
import { SettingsView } from './components/settings/SettingsView';
import { ToastContainer } from './components/common/ToastContainer';
import { ToastProvider, useToastContext } from './context/ToastContext';
import { useSettings } from './hooks/useSettings';
import { useDownloads } from './hooks/useDownloads';
import { useServerStatus } from './hooks/useServerStatus';
import { useExtractionQueue } from './hooks/useExtractionQueue';
import { openDataFolder, openLogsFolder } from './ipc/commands';

const MemoizedFileQueuePanel = React.memo(FileQueuePanel);
const MemoizedDocumentPreviewPanel = React.memo(DocumentPreviewPanel);
const MemoizedExtractedTextPanel = React.memo(ExtractedTextPanel);

function AppContent() {
  const [currentTab, setCurrentTab] = useState<NavRailTab>('workspace');
  const [isQueueOpen, setIsQueueOpen] = useState<boolean>(true);
  const { toast } = useToastContext();

  const {
    settings,
    hardwareHint,
    saveError,
    clearSaveError,
    isDetectingHardware,
    handleSaveSettings,
    handleDpiChange,
    handleRedetectHardware,
  } = useSettings();
  const {
    snapshot: downloadSnapshot,
    progressByTarget,
    errorByTarget,
    startingByTarget,
    refreshStatus: refreshDownloads,
    startRuntimeDownload,
    startVlmDownload,
    startLayoutDownload,
    handleCancelDownload,
  } = useDownloads();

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

  const { serverStatus, isTransitioning, isEngineOnline, handleToggleServer } =
    useServerStatus(runningJobDocId);

  const handleTabChange = useCallback(
    (nextTab: NavRailTab) => {
      setCurrentTab(nextTab);
      if (nextTab === 'settings') {
        refreshDownloads();
      }
    },
    [refreshDownloads]
  );

  const handleToggleQueue = useCallback(() => {
    if (currentTab !== 'workspace') {
      setCurrentTab('workspace');
      setIsQueueOpen(true);
    } else {
      setIsQueueOpen((prev) => !prev);
    }
  }, [currentTab]);

  const handleOpenSettings = useCallback(() => {
    handleTabChange('settings');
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

  return (
    <div className="bg-[#202020] text-[#F3F3F3] antialiased h-screen overflow-hidden flex flex-row font-sans text-[14px] select-text relative">
      <a
        href="#main-content"
        onClick={(e) => {
          e.preventDefault();
          document.getElementById('main-content')?.focus();
        }}
        className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-40 focus:px-3 focus:py-1.5 focus:rounded-md focus:bg-[#60CDFF] focus:text-[#000000] focus:font-semibold focus:text-[13px] focus:shadow-xs focus:outline-none focus:ring-2 focus:ring-[#F3F3F3]"
      >
        Skip to main content
      </a>

      <NavRail
        activeTab={currentTab}
        onSelectTab={handleTabChange}
        isQueueOpen={isQueueOpen}
        onToggleQueue={handleToggleQueue}
        onOpenLogsFolder={handleOpenLogs}
      />

      <div className="flex-1 flex flex-col min-w-0 h-full overflow-hidden">
        <TopNavBar
          onToggleServer={handleToggleServer}
          onOpenDataFolder={handleOpenData}
          serverStatus={serverStatus}
          isExtracting={runningJobDocId !== null}
          isTransitioning={isTransitioning}
        />

        <main
          id="main-content"
          tabIndex={-1}
          aria-label="AksaraSight Workspace"
          className="flex-1 min-h-0 flex flex-col overflow-hidden relative focus:outline-none"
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
                downloadSnapshot={downloadSnapshot}
                progressByTarget={progressByTarget}
                errorByTarget={errorByTarget}
                startingByTarget={startingByTarget}
                saveError={saveError}
                onClearSaveError={clearSaveError}
                isDetectingHardware={isDetectingHardware}
                onRedetectHardware={handleRedetectHardware}
                onSave={handleSaveSettings}
                onClose={() => handleTabChange('workspace')}
                onDownloadRuntime={startRuntimeDownload}
                onDownloadVlm={startVlmDownload}
                onDownloadLayout={startLayoutDownload}
                onCancelDownload={handleCancelDownload}
                onOpenDataFolder={handleOpenData}
                onOpenLogsFolder={handleOpenLogs}
              />
            </div>
          ) : (
            <div
              id="view-workspace"
              aria-label="Workspace View"
              className="flex-1 min-h-0 flex flex-col lg:flex-row p-2 bg-[#202020] overflow-hidden relative z-10 animate-fade-in"
            >
              <aside
                id="workspace-file-queue"
                aria-label="Document Queue"
                inert={!isQueueOpen ? true : undefined}
                aria-hidden={!isQueueOpen}
                className={`shrink-0 lg:h-full bg-[#272727] rounded-lg border border-white/[0.04] overflow-hidden flex flex-col shadow-xs transition-[width,height,opacity,margin] duration-200 ease-fluent ${
                  isQueueOpen
                    ? 'w-full h-[220px] lg:h-full lg:w-[252px] opacity-100 lg:mr-2 mb-2 lg:mb-0'
                    : 'w-full h-0 lg:h-full lg:w-0 opacity-0 pointer-events-none border-0 overflow-hidden mr-0 lg:mr-0 mb-0 lg:mb-0'
                }`}
              >
                <div className="w-full lg:w-[252px] h-[220px] lg:h-full shrink-0 flex flex-col overflow-hidden">
                  <MemoizedFileQueuePanel
                    documents={documents}
                    selectedDocId={selectedDocId}
                    isDragOver={isDragOver}
                    onSelectDoc={setSelectedDocId}
                    onOpenFilesDialog={handleOpenFilesDialog}
                    onClearFinished={handleClearFinished}
                    onOpenSettings={handleOpenSettings}
                    onRetryDoc={(id) =>
                      handleRunDocumentExtraction(id, settings.prompt_mode, settings.dpi)
                    }
                    onRemoveDoc={handleRemoveDoc}
                    onCancelWait={handleCancelExtraction}
                  />
                </div>
              </aside>

              <div className="flex-1 min-w-0 min-h-0 flex flex-col lg:flex-row gap-2 lg:h-full overflow-hidden">
                <div className="flex-1 min-w-0 min-h-0 bg-[#272727] rounded-lg border border-white/[0.04] overflow-hidden flex flex-col shadow-xs">
                  <MemoizedDocumentPreviewPanel
                    document={selectedDocument}
                    onPageChange={handlePageChange}
                  />
                </div>
                <div className="flex-1 min-w-0 min-h-0 bg-[#272727] rounded-lg border border-white/[0.04] overflow-hidden flex flex-col shadow-xs">
                  <MemoizedExtractedTextPanel
                    document={selectedDocument}
                    runningJobDocId={runningJobDocId}
                    isEngineOnline={isEngineOnline}
                    isTransitioning={isTransitioning || serverStatus?.status === 'STARTING'}
                    selectedDpi={settings.dpi}
                    onDpiChange={handleDpiChange}
                    onStartEngine={handleToggleServer}
                    onOpenSettings={handleOpenSettings}
                    onExportDocument={handleExportDocument}
                    onRunDocumentExtraction={handleRunDocumentExtraction}
                    onCancelExtraction={handleCancelExtraction}
                  />
                </div>
              </div>
            </div>
          )}
        </main>

        <BottomStatusBar serverStatus={serverStatus} backend={settings.backend} />
      </div>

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
