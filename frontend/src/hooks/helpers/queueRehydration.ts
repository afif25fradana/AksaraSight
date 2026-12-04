import { DocumentItem, DocumentStatus, SSECompletedEventData } from '../../types';

export function mergeRehydratedDocuments(
  prevDocs: DocumentItem[],
  serverDocs: DocumentItem[]
): DocumentItem[] {
  if (!serverDocs || serverDocs.length === 0) return [];
  return serverDocs.map((sDoc) => {
    const existing = prevDocs.find((d) => d.id === sDoc.id);
    if (!existing) return sDoc;

    // Reset stale local state on run change, including re-extractions when existing.runId was unset
    const hasOptimisticResetWithStalePages =
      existing.status === 'Processing' &&
      (existing.processedPages || 0) === 0 &&
      Object.keys(existing.pagesData || {}).length > 0;
    const isNewRun =
      Boolean(existing.runId && sDoc.runId && existing.runId !== sDoc.runId) ||
      (!existing.runId &&
        Boolean(sDoc.runId) &&
        ((sDoc.status === 'Waiting' && sDoc.statusNote !== 'Job cancelled') ||
          (sDoc.status === 'Processing' &&
            (existing.status !== 'Processing' || hasOptimisticResetWithStalePages)) ||
          ((sDoc.status === 'Done' || sDoc.status === 'Truncated' || sDoc.status === 'Failed') &&
            hasOptimisticResetWithStalePages)));
    if (isNewRun) {
      return sDoc;
    }

    const mergedPagesData = { ...(sDoc.pagesData || {}), ...(existing.pagesData || {}) };
    const sortedKeys = Object.keys(mergedPagesData).map(Number).sort((a, b) => a - b);
    const fullText = sortedKeys.map((k) => mergedPagesData[k]?.text || '').join('\n\n---\n\n');

    const existingPagesCount = Object.keys(existing.pagesData || {}).length;
    const serverPagesCount = Object.keys(sDoc.pagesData || {}).length;

    const processedPages = Math.max(existing.processedPages || 0, sDoc.processedPages || 0);
    const isOptimisticStart =
      existing.status === 'Processing' && sDoc.status === 'Not extracted';
    const isStaleProcessingSnapshot =
      sDoc.status === 'Processing' &&
      Boolean(existing.runId && existing.runId === sDoc.runId) &&
      (existing.status === 'Done' || existing.status === 'Truncated' || existing.status === 'Failed');
    const resolvedStatus: DocumentStatus = isOptimisticStart
      ? 'Processing'
      : isStaleProcessingSnapshot
        ? existing.status
        : sDoc.status;

    const resolvedStatusNote = isStaleProcessingSnapshot
      ? existing.statusNote
      : sDoc.statusNote ||
        (resolvedStatus === 'Truncated' && Object.values(mergedPagesData).some((p) => !p.isTruncated && (Boolean(p.error) || p.status === 'PARTIAL' || p.status === 'FAILED'))
          ? 'Partial extraction completed with errors'
          : sDoc.statusNote);

    return {
      ...sDoc,
      status: resolvedStatus,
      statusNote: resolvedStatusNote,
      currentPage: existing.currentPage > 1 ? existing.currentPage : sDoc.currentPage,
      previewImageUrl:
        existing.currentPage > 1 && existing.previewImageUrl
          ? existing.previewImageUrl
          : sDoc.previewImageUrl,
      processedPages: processedPages,
      pagesData: mergedPagesData,
      extractedText:
        (existingPagesCount > serverPagesCount ? existing.extractedText : fullText) || sDoc.extractedText,
    };
  });
}

export function computeConsistentDocuments(
  documents: DocumentItem[],
  runningJobDocId: string | null,
  isEngineOnline: boolean
): DocumentItem[] {
  return documents.map((doc) => {
    const hasText = Boolean(doc.extractedText && doc.extractedText.trim().length > 0);

    // Cannot be Done without extracted text UNLESS all pages were processed
    if (doc.status === 'Done' && !hasText && (doc.processedPages || 0) === 0) {
      return { ...doc, status: 'Waiting' as const };
    }

    // Only runningJobDocId can be in Processing state
    if (doc.status === 'Processing' && doc.id !== runningJobDocId) {
      return { ...doc, status: 'Waiting' as const, statusNote: doc.statusNote || 'Queued' };
    }

    // When offline, unprocessed file must be Waiting or Not extracted
    if (!isEngineOnline) {
      if (doc.status === 'Processing') {
        return { ...doc, status: 'Waiting' as const, statusNote: 'Engine offline' };
      }
      if (!hasText && doc.status !== 'Failed' && doc.status !== 'Truncated') {
        return { ...doc, status: 'Not extracted' as const };
      }
    }

    return doc;
  });
}

export function isNonTruncationPartial(doc: DocumentItem): boolean {
  if (doc.status !== 'Truncated') return false;
  const pages = Object.values(doc.pagesData || {});
  if (pages.some((p) => Boolean(p.isTruncated))) return false;
  if (doc.statusNote && /truncat|token limit|ceiling reached/i.test(doc.statusNote)) {
    return false;
  }
  const hasNonTruncPageIssue = pages.some(
    (p) => !p.isTruncated && (Boolean(p.error) || p.status === 'PARTIAL' || p.status === 'FAILED')
  );
  return hasNonTruncPageIssue || Boolean(doc.statusNote);
}

export function applyPageProgressToDocument(
  doc: DocumentItem,
  data: {
    page_number: number;
    text: string;
    latency?: number;
    tokens?: number;
    truncated?: boolean;
    status?: string | null;
    error?: string | null;
  }
): DocumentItem {
  const updatedPagesData = { ...(doc.pagesData || {}) };
  updatedPagesData[data.page_number] = {
    pageNumber: data.page_number,
    text: data.text,
    latency: data.latency,
    tokens: data.tokens,
    isTruncated: data.truncated,
    status: data.status ?? null,
    error: data.error ?? null,
  };

  const sortedKeys = Object.keys(updatedPagesData).map(Number).sort((a, b) => a - b);
  const fullText = sortedKeys.map((k) => updatedPagesData[k]?.text || '').join('\n\n---\n\n');

  return {
    ...doc,
    processedPages: data.page_number,
    pagesData: updatedPagesData,
    extractedText: fullText,
  };
}

export function applyCompletedToDocument(
  doc: DocumentItem,
  data: SSECompletedEventData
): DocumentItem {
  const hasTruncatedPage = Object.values(doc.pagesData || {}).some((p) => p.isTruncated);
  const isPartialOrTruncated =
    data.status === 'partial' ||
    data.truncated === true ||
    hasTruncatedPage;

  const isTruncation =
    data.truncated === true ||
    (data.truncated !== false && (hasTruncatedPage || data.status === 'partial'));

  return {
    ...doc,
    status: (isPartialOrTruncated ? 'Truncated' : 'Done') as DocumentStatus,
    statusNote: isPartialOrTruncated
      ? (data.status_note ||
          doc.statusNote ||
          (isTruncation
            ? 'Output truncated (hit token limit)'
            : 'Partial extraction completed with errors'))
      : undefined,
    processedPages: data.total_pages || doc.pages,
  };
}
