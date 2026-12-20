import { useState, useEffect, useCallback, useMemo, useRef } from 'react';
import type { DocumentItem, ExportFormat, PromptMode } from '../types';
import {
  cancelExtraction,
  clearFinishedDocuments,
  enqueueExtraction,
  exportDocument,
  getPreviewUrl,
  listDocuments,
  registerDocuments,
  removeDocument,
  type ExportDocumentOptions,
} from '../ipc/commands';
import {
  onDocumentsRejected,
  onExtractionFinished,
  onPageExtracted,
  onQueueUpdated,
  subscribeDragDrop,
} from '../ipc/events';
import { pickDocumentsDialog, saveExportDialog } from '../ipc/dialogs';
import { useToastContext } from '../context/ToastContext';

export function resolveNextSelectedDocId(
  prev: string | null,
  docs: DocumentItem[],
  autoSelectFirst = false
): string | null {
  // Keep explicit Intake View (null) open during background queue updates.
  if (prev === null) {
    return autoSelectFirst ? (docs[0]?.id ?? null) : null;
  }
  if (docs.some((d) => d.id === prev)) return prev;
  return docs[0]?.id ?? null;
}

export function useExtractionQueue(selectedDpi: number) {
  const [rawDocuments, setRawDocuments] = useState<DocumentItem[]>([]);
  const [selectedDocId, setSelectedDocIdState] = useState<string | null>(null);
  const [currentPageByDoc, setCurrentPageByDoc] = useState<Record<string, number>>({});
  const [isDragOver, setIsDragOver] = useState(false);
  const explicitSelectionRef = useRef(false);
  const { toast } = useToastContext();

  const setSelectedDocId = useCallback((id: string | null) => {
    explicitSelectionRef.current = true;
    setSelectedDocIdState(id);
  }, []);

  const applyQueueSnapshot = useCallback((docs: DocumentItem[], autoSelectFirst = false) => {
    setRawDocuments(docs);
    setSelectedDocIdState((prev) => resolveNextSelectedDocId(prev, docs, autoSelectFirst));
  }, []);

  const handleRegisterPaths = useCallback(
    async (paths: string[]) => {
      if (paths.length === 0) return;
      try {
        const added = await registerDocuments(paths);
        if (added.length > 0) {
          explicitSelectionRef.current = true;
          setSelectedDocIdState((prev) => prev ?? added[0].id);
          toast.success(
            added.length === 1
              ? `Added ${added[0].name}`
              : `Added ${added.length} documents`
          );
        }
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  useEffect(() => {
    let disposed = false;
    const cleanups: Array<() => void> = [];

    const track = (promise: Promise<() => void>, label: string) => {
      promise
        .then((unlisten) => {
          if (disposed) {
            unlisten();
          } else {
            cleanups.push(unlisten);
          }
        })
        .catch((err) => console.warn(`Failed to subscribe to ${label}:`, err));
    };

    listDocuments()
      .then((docs) => {
        if (!disposed) applyQueueSnapshot(docs, !explicitSelectionRef.current);
      })
      .catch((err) => console.warn('Failed to list documents:', err));

    track(
      onQueueUpdated((docs) => {
        if (disposed) return;
        applyQueueSnapshot(docs, false);
      }),
      'queue-updated'
    );
    track(
      onPageExtracted((ev) => {
        if (disposed) return;
        setRawDocuments((prev) =>
          prev.map((doc) => {
            if (doc.id !== ev.doc_id) return doc;
            const nextPages = { ...doc.pagesData, [ev.page_num]: ev.page };
            return {
              ...doc,
              processedPages: Object.keys(nextPages).length,
              pagesData: nextPages,
            };
          })
        );
      }),
      'page-extracted'
    );
    track(
      onExtractionFinished((ev) => {
        if (disposed) return;
        if (ev.status === 'Failed' && ev.error) {
          toast.error(ev.error);
        } else if (ev.status === 'Done') {
          if (ev.error) {
            toast.warning(`Extraction completed with notice: ${ev.error}`);
          } else {
            toast.success('Document extraction completed');
          }
        } else if (ev.status === 'Truncated') {
          toast.warning(ev.error || 'Document extraction completed with partial/truncated pages');
        }
      }),
      'extraction-finished'
    );
    track(
      onDocumentsRejected((errors) => {
        if (disposed || errors.length === 0) return;
        toast.warning(
          errors.length === 1 ? errors[0] : `${errors.length} files skipped: ${errors[0]}`
        );
      }),
      'documents-rejected'
    );
    track(
      subscribeDragDrop({
        onDragHoverChange: (hovering) => {
          if (!disposed) setIsDragOver(hovering);
        },
        onFilesDropped: (paths) => {
          if (!disposed) void handleRegisterPaths(paths);
        },
        onUnsupportedFilesDropped: (paths) => {
          if (disposed || paths.length === 0) return;
          const firstName = paths[0].split(/[\\/]/).pop() || paths[0];
          toast.warning(
            paths.length === 1
              ? `Unsupported file skipped: ${firstName}`
              : `${paths.length} unsupported files skipped (e.g. ${firstName})`
          );
        },
      }),
      'drag-drop'
    );

    return () => {
      disposed = true;
      cleanups.forEach((fn) => fn());
    };
  }, [applyQueueSnapshot, handleRegisterPaths, toast]);

  const documents = useMemo(() => {
    return rawDocuments.map((doc) => {
      const page = Math.min(Math.max(1, currentPageByDoc[doc.id] ?? 1), Math.max(1, doc.pages));
      return {
        ...doc,
        currentPage: page,
        previewImageUrl: getPreviewUrl(doc.id, page, selectedDpi),
      };
    });
  }, [rawDocuments, currentPageByDoc, selectedDpi]);

  const selectedDocument = useMemo(
    () => documents.find((d) => d.id === selectedDocId) ?? null,
    [documents, selectedDocId]
  );

  const runningJobDocId = useMemo(
    () => documents.find((d) => d.status === 'Processing')?.id ?? null,
    [documents]
  );

  const handleOpenFilesDialog = useCallback(async () => {
    try {
      const paths = await pickDocumentsDialog();
      await handleRegisterPaths(paths);
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [handleRegisterPaths, toast]);

  const handlePageChange = useCallback(
    (newPage: number) => {
      if (!selectedDocId) return;
      setCurrentPageByDoc((prev) => ({ ...prev, [selectedDocId]: newPage }));
    },
    [selectedDocId]
  );

  const handleRunDocumentExtraction = useCallback(
    async (docId: string, promptMode: PromptMode, dpi: number) => {
      try {
        await enqueueExtraction(docId, promptMode, dpi);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  const handleCancelExtraction = useCallback(
    async (docId: string) => {
      try {
        await cancelExtraction(docId);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  const handleRemoveDoc = useCallback(
    async (docId: string) => {
      try {
        await removeDocument(docId);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  const handleClearFinished = useCallback(async () => {
    try {
      await clearFinishedDocuments();
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [toast]);

  const handleExportDocument = useCallback(
    async (
      doc: DocumentItem,
      format: ExportFormat,
      options?: ExportDocumentOptions
    ): Promise<boolean> => {
      try {
        const destPath = await saveExportDialog(doc.name, format);
        if (!destPath) return false;
        const writtenPath = await exportDocument(doc.id, format, destPath, options);
        const label = format === 'docx' ? 'Word document' : 'Markdown';
        toast.success(`Exported ${label} to ${writtenPath}`);
        return true;
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
        return false;
      }
    },
    [toast]
  );

  return {
    documents,
    selectedDocId,
    setSelectedDocId,
    selectedDocument,
    runningJobDocId,
    isDragOver,
    handleOpenFilesDialog,
    handleRegisterPaths,
    handlePageChange,
    handleRunDocumentExtraction,
    handleCancelExtraction,
    handleRemoveDoc,
    handleClearFinished,
    handleExportDocument,
  };
}
