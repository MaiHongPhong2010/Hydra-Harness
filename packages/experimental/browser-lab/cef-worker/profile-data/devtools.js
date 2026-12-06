globalThis.hydraIsolateZoom = async (ticket) => {
  let ok = false;
  try {
    const tab = chrome.devtools.inspectedWindow.tabId;
    await chrome.tabs.setZoomSettings(tab, { mode: 'automatic', scope: 'per-tab' });
    ok = (await chrome.tabs.getZoomSettings(tab)).scope === 'per-tab';
  } catch {
    // The inspected Chromium tab can close before the settings call resolves.
  }
  document.getElementById('zoom-report')?.remove();
  const report = document.createElement('iframe');
  report.id = 'zoom-report';
  report.src = chrome.runtime.getURL(`clear.html?zoom=${ticket}&ok=${Number(ok)}`);
  document.body.append(report);
};
