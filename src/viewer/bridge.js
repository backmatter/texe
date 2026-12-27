const POLL_INTERVAL_MS = 700;
const RELOAD_TIMEOUT_MS = 15_000;

let generation;
let reloadInProgress = false;

function nextFrame() {
  return new Promise(resolve => requestAnimationFrame(resolve));
}

function waitForEvent(eventBus, name, timeoutMs) {
  return new Promise(resolve => {
    const timeout = setTimeout(() => resolve(false), timeoutMs);
    eventBus.on(name, () => {
      clearTimeout(timeout);
      resolve(true);
    }, { once: true });
  });
}

function captureView(pdfViewer) {
  return {
    pageNumber: pdfViewer.currentPageNumber,
    scaleValue: pdfViewer.currentScaleValue,
    scrollLeft: pdfViewer.container.scrollLeft,
    scrollTop: pdfViewer.container.scrollTop,
    pagesRotation: pdfViewer.pagesRotation,
    scrollMode: pdfViewer.scrollMode,
    spreadMode: pdfViewer.spreadMode,
  };
}

async function restoreView(pdfViewer, view) {
  pdfViewer.pagesRotation = view.pagesRotation;
  pdfViewer.scrollMode = view.scrollMode;
  pdfViewer.spreadMode = view.spreadMode;
  pdfViewer.currentScaleValue = view.scaleValue;
  pdfViewer.currentPageNumber = Math.max(1, Math.min(view.pageNumber, pdfViewer.pagesCount));

  // PDF.js updates scale and page layout asynchronously. Restore the exact
  // viewport only after those layout updates have settled.
  await nextFrame();
  await nextFrame();
  pdfViewer.container.scrollTo(view.scrollLeft, view.scrollTop);
}

async function reloadPdf(app, nextGeneration) {
  const view = captureView(app.pdfViewer);
  const pagesLoaded = waitForEvent(
    app.eventBus,
    "pagesloaded",
    RELOAD_TIMEOUT_MS,
  );

  await app.open({ url: `/paper.pdf?v=${nextGeneration}` });
  await pagesLoaded;
  await restoreView(app.pdfViewer, view);
}

function showStatus(message, stale = false) {
  let status = document.getElementById("texe-build-status");
  if (!status) {
    status = document.createElement("div");
    status.id = "texe-build-status";
    status.setAttribute("role", "status");
    status.style.cssText = "position:fixed;bottom:0;left:0;right:0;z-index:10000;padding:6px 12px;font:13px sans-serif;background:#20252b;color:white;pointer-events:none";
    document.body.appendChild(status);
  }
  status.textContent = message;
  status.style.background = stale ? "#873b12" : "#20252b";
}

async function readStatus() {
  const response = await fetch("/status", { cache: "no-store", signal: AbortSignal.timeout(3000) });
  if (!response.ok) {
    throw new Error(`viewer status returned ${response.status}`);
  }
  return response.json();
}

async function poll(app) {
  if (reloadInProgress) {
    return;
  }

  try {
    const status = await readStatus();
    const nextGeneration = Number(status.generation);
    const messages = {
      waiting: "Waiting for the first build.",
      building: "Building… The displayed PDF may be from an earlier build.",
      failed: nextGeneration === 0 ? "Build failed. No PDF has been produced yet. See the terminal for the error." : "Build failed. The displayed PDF is from the previous successful build. See the terminal for the error.",
      ready: "PDF up to date",
    };
    showStatus(messages[status.state] || "Waiting for build status", status.state === "failed");
    if (generation === undefined) {
      generation = nextGeneration;
      document.documentElement.dataset.texeGeneration = String(generation);
      if (app.pdfDocument || nextGeneration === 0) return;
      generation = -1;
    }
    if (nextGeneration === 0 || nextGeneration === generation) {
      return;
    }

    reloadInProgress = true;
    await reloadPdf(app, nextGeneration);
    generation = nextGeneration;
    document.documentElement.dataset.texeGeneration = String(generation);
  } catch (error) {
    showStatus("Viewer disconnected or unable to refresh. The displayed PDF may be out of date. Keep texe watch running; reconnecting automatically…", true);
    console.warn("texe could not refresh the PDF; it will retry", error);
  } finally {
    reloadInProgress = false;
  }
}

async function start() {
  const app = window.PDFViewerApplication;
  await app.initializedPromise;
  await poll(app);
  setInterval(() => poll(app), POLL_INTERVAL_MS);
}

if (window.PDFViewerApplication) {
  start();
} else {
  document.addEventListener("webviewerloaded", start, { once: true });
}
