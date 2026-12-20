import { isTauri } from '@tauri-apps/api/core';
import { getCurrentWindow, ProgressBarStatus, type ProgressBarState } from '@tauri-apps/api/window';

export { ProgressBarStatus, type ProgressBarState };

export async function setTaskbarProgress(state: ProgressBarState): Promise<void> {
  try {
    if (!isTauri()) return;
  } catch {
    return;
  }
  const payload: ProgressBarState =
    state.progress !== undefined
      ? {
          status: state.status,
          progress: Math.round(Math.min(100, Math.max(0, state.progress))),
        }
      : { status: state.status };
  try {
    await getCurrentWindow().setProgressBar(payload);
  } catch (err) {
    console.warn('[taskbar] setProgressBar failed:', err);
  }
}
