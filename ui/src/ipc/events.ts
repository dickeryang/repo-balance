import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { ProgressEvent, ScanDoneEvent, ScanErrorEvent } from '../types/models'

export async function onScanDone(callback: (payload: ScanDoneEvent) => void): Promise<UnlistenFn> {
  return listen<ScanDoneEvent>('scan-done', (event) => {
    callback(event.payload)
  })
}

export async function onScanProgress(callback: (progress: ProgressEvent) => void): Promise<UnlistenFn> {
  return listen<ProgressEvent>('scan-progress', (event) => {
    callback(event.payload)
  })
}

export async function onScanError(callback: (payload: ScanErrorEvent) => void): Promise<UnlistenFn> {
  return listen<ScanErrorEvent>('scan-error', (event) => {
    callback(event.payload)
  })
}