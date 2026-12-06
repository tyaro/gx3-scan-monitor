export const desktop = window.__SCAN_MONITOR_DESKTOP__ === true;

export async function desktopInvoke(command, args) {
  try {
    return await window.__TAURI_INTERNALS__.invoke(command, args);
  } catch (error) {
    throw new Error(error instanceof Error ? error.message : String(error));
  }
}

export async function downloadFile(blob, filename) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  if (!desktop) {
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    return true;
  }
  try {
    return await new Promise((resolve, reject) => {
      const abort = setTimeout(() => {
        window.removeEventListener('scan-monitor:download', complete);
        reject(new Error('ファイル保存の完了を確認できませんでした。'));
      }, 180000);
      function complete({ detail }) {
        if (detail?.url !== url) return;
        clearTimeout(abort);
        window.removeEventListener('scan-monitor:download', complete);
        if (detail.result === 'failed') reject(new Error('ファイルを保存できませんでした。'));
        else resolve(detail.result === 'saved');
      }
      window.addEventListener('scan-monitor:download', complete);
      document.body.append(link);
      link.click();
      link.remove();
    });
  } finally { URL.revokeObjectURL(url); }
}
