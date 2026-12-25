import { describe, it, expect } from 'vitest';
import constantsRs from '../../../src-tauri/src/constants.rs?raw';
import { PINNED_ARTIFACTS } from '../constants/artifacts';

function extractRustConstStr(source: string, name: string): string {
  const match = source.match(
    new RegExp(`pub\\s+const\\s+${name}:\\s*&str\\s*=\\s*"([^"]+)"\\s*;`)
  );
  if (!match) {
    throw new Error(`Missing Rust &str constant ${name} in constants.rs`);
  }
  return match[1];
}

function extractRustConstU64(source: string, name: string): number {
  const match = source.match(
    new RegExp(`pub\\s+const\\s+${name}:\\s*u64\\s*=\\s*([0-9_]+)\\s*;`)
  );
  if (!match) {
    throw new Error(`Missing Rust u64 constant ${name} in constants.rs`);
  }
  return Number(match[1].replace(/_/g, ''));
}

function extractRustRuntimeSize(source: string, assetName: string): number {
  const escaped = assetName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = source.match(new RegExp(`\\("${escaped}",\\s*([0-9_]+)\\)`));
  if (!match) {
    throw new Error(`Missing PINNED_RUNTIME_SIZES entry for ${assetName} in constants.rs`);
  }
  return Number(match[1].replace(/_/g, ''));
}

describe('Rust-TS Pinned Artifact Parity & Zero Stale v2.1.0 Literals', () => {
  it('keeps PINNED_ARTIFACTS in exact parity with src-tauri/src/constants.rs', () => {
    const pinnedLlamaBuild = extractRustConstStr(constantsRs, 'PINNED_LLAMA_BUILD');
    const llamaGithubRepo = extractRustConstStr(constantsRs, 'LLAMA_GITHUB_REPO');
    const cudartBytes = extractRustRuntimeSize(
      constantsRs,
      'cudart-llama-bin-win-cuda-12.4-x64.zip'
    );
    const llamaCudaBytes = extractRustRuntimeSize(
      constantsRs,
      `llama-${pinnedLlamaBuild}-bin-win-cuda-12.4-x64.zip`
    );
    const cudaTotalBytes = cudartBytes + llamaCudaBytes;
    const expectedCudaSizeLabel = `${(cudaTotalBytes / (1024 * 1024)).toFixed(1)} MB`;

    expect(PINNED_ARTIFACTS.runtime.version).toBe(pinnedLlamaBuild);
    expect(PINNED_ARTIFACTS.runtime.repo).toBe(llamaGithubRepo);
    expect(PINNED_ARTIFACTS.runtime.label).toBe(`llama-server Runtime (${pinnedLlamaBuild})`);
    expect(PINNED_ARTIFACTS.runtime.managedTitle).toBe(
      `Managed llama-server Runtime (${pinnedLlamaBuild})`
    );
    expect(PINNED_ARTIFACTS.runtime.cudaTotalBytes).toBe(cudaTotalBytes);
    expect(PINNED_ARTIFACTS.runtime.cudaSizeLabel).toBe(expectedCudaSizeLabel);

    const vlmDisplayName = extractRustConstStr(constantsRs, 'VLM_DISPLAY_NAME');
    const vlmRepo = extractRustConstStr(constantsRs, 'PINNED_VLM_REPO');
    const vlmRevision = extractRustConstStr(constantsRs, 'PINNED_VLM_REVISION');
    const vlmModelFilename = extractRustConstStr(constantsRs, 'VLM_MODEL_FILENAME');
    const vlmMmprojFilename = extractRustConstStr(constantsRs, 'VLM_MMPROJ_FILENAME');
    const vlmModelBytes = extractRustConstU64(constantsRs, 'VLM_MODEL_SIZE_BYTES');
    const vlmMmprojBytes = extractRustConstU64(constantsRs, 'VLM_MMPROJ_SIZE_BYTES');
    const expectedVlmSizeLabel = `${((vlmModelBytes + vlmMmprojBytes) / 1024 ** 3).toFixed(2)} GB`;

    const vlmDirMatch = constantsRs.match(
      /pub\s+fn\s+vlm_models_dir\(\)\s*->\s*PathBuf\s*\{\s*app_data_dir\(\)\.join\("([^"]+)"\)\.join\("([^"]+)"\)\s*\}/
    );
    expect(vlmDirMatch).not.toBeNull();
    const expectedVlmDir = `${vlmDirMatch![1]}/${vlmDirMatch![2]}`;

    expect(PINNED_ARTIFACTS.vlm.title).toBe(vlmDisplayName);
    expect(PINNED_ARTIFACTS.vlm.setupTitle).toBe(`${vlmDisplayName} + mmproj`);
    expect(PINNED_ARTIFACTS.vlm.repo).toBe(vlmRepo);
    expect(PINNED_ARTIFACTS.vlm.revision).toBe(vlmRevision);
    expect(PINNED_ARTIFACTS.vlm.repoRevision).toBe(`${vlmRepo} (${vlmRevision.slice(0, 7)})`);
    expect(PINNED_ARTIFACTS.vlm.modelFilename).toBe(vlmModelFilename);
    expect(PINNED_ARTIFACTS.vlm.mmprojFilename).toBe(vlmMmprojFilename);
    expect(PINNED_ARTIFACTS.vlm.dir).toBe(expectedVlmDir);
    expect(PINNED_ARTIFACTS.vlm.modelSizeBytes).toBe(vlmModelBytes);
    expect(PINNED_ARTIFACTS.vlm.mmprojSizeBytes).toBe(vlmMmprojBytes);
    expect(PINNED_ARTIFACTS.vlm.sizeLabel).toBe(expectedVlmSizeLabel);

    const layoutDisplayName = extractRustConstStr(constantsRs, 'LAYOUT_DISPLAY_NAME');
    const layoutRepo = extractRustConstStr(constantsRs, 'PINNED_LAYOUT_REPO');
    const layoutRevision = extractRustConstStr(constantsRs, 'PINNED_LAYOUT_REVISION');
    const layoutFilename = extractRustConstStr(constantsRs, 'LAYOUT_MODEL_FILENAME');
    const layoutSizeBytes = extractRustConstU64(constantsRs, 'LAYOUT_MODEL_SIZE_BYTES');
    const expectedLayoutSizeLabel = `${(layoutSizeBytes / (1024 * 1024)).toFixed(1)} MB`;

    const layoutDirMatch = constantsRs.match(
      /pub\s+fn\s+layout_models_dir\(\)\s*->\s*PathBuf\s*\{\s*app_data_dir\(\)\.join\("([^"]+)"\)\.join\("([^"]+)"\)\s*\}/
    );
    expect(layoutDirMatch).not.toBeNull();
    const expectedLayoutDir = `${layoutDirMatch![1]}/${layoutDirMatch![2]}`;

    expect(PINNED_ARTIFACTS.layout.title).toBe(layoutDisplayName);
    expect(PINNED_ARTIFACTS.layout.repo).toBe(layoutRepo);
    expect(PINNED_ARTIFACTS.layout.revision).toBe(layoutRevision);
    expect(PINNED_ARTIFACTS.layout.repoRevision).toBe(
      `${layoutRepo} (${layoutRevision.slice(0, 7)})`
    );
    expect(PINNED_ARTIFACTS.layout.filename).toBe(layoutFilename);
    expect(PINNED_ARTIFACTS.layout.dir).toBe(expectedLayoutDir);
    expect(PINNED_ARTIFACTS.layout.sizeBytes).toBe(layoutSizeBytes);
    expect(PINNED_ARTIFACTS.layout.sizeLabel).toBe(expectedLayoutSizeLabel);
  });

  it('contains zero stale v2.1.0 or DocLayoutV3 artifact literals across frontend/src/', () => {
    const stalePattern = new RegExp(
      ['paddleocr-vl-1\\.6', 'b11361', 'pp[-_]?doclayout[-_]?v3', '124\\.5\\s*MB', '46bbdf1'].join(
        '|'
      ),
      'i'
    );
    const sources = import.meta.glob<string>('../**/*.{ts,tsx}', {
      query: '?raw',
      import: 'default',
      eager: true,
    });

    const entries = Object.entries(sources).filter(
      ([filePath]) => !filePath.endsWith('artifacts_parity.test.ts')
    );
    expect(entries.length).toBeGreaterThan(20);

    const violations: string[] = [];
    for (const [filePath, content] of entries) {
      const match = content.match(stalePattern);
      if (match) {
        violations.push(`${filePath}: ${match[0]}`);
      }
    }

    expect(violations).toEqual([]);
  });
});
