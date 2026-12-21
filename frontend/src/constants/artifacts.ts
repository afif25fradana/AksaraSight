export const PINNED_ARTIFACTS = {
  runtime: {
    version: 'b11361',
    label: 'llama-server Runtime (b11361)',
    managedTitle: 'Managed llama-server Runtime (b11361)',
  },
  vlm: {
    name: 'PaddleOCR-VL-1.6',
    title: 'PaddleOCR-VL-1.6-GGUF',
    setupTitle: 'PaddleOCR-VL-1.6-GGUF + mmproj',
    repoRevision: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF (511b096)',
    sizeLabel: '1.69 GB',
  },
  layout: {
    name: 'PP-DocLayoutV3',
    title: 'PP-DocLayoutV3 ONNX',
    repoRevision: 'PaddlePaddle/PP-DocLayoutV3_onnx (46bbdf1)',
    sizeLabel: '124.5 MB',
  },
} as const;
