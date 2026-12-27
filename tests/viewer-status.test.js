const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const source = fs.readFileSync(
  path.join(__dirname, "../src/viewer/bridge.js"),
  "utf8",
);

// Runs the bridge in a page with this viewer. `poll` asks for the status again.
async function openPage(app, readStatus) {
  const page = {};
  vm.runInNewContext(source, {
    document: {
      documentElement: { dataset: {} },
      getElementById: () => page.banner,
      createElement: () => ({ style: {}, setAttribute() {} }),
      body: {
        appendChild: (node) => {
          page.banner = node;
        },
      },
    },
    window: {
      PDFViewerApplication: {
        initializedPromise: Promise.resolve(),
        pdfDocument: {},
        ...app,
      },
    },
    setInterval: (callback) => {
      page.poll = callback;
    },
    setTimeout,
    clearTimeout,
    requestAnimationFrame: setImmediate,
    fetch: async () => ({ ok: true, json: async () => readStatus() }),
    AbortSignal,
    console: { warn() {} },
  });
  await new Promise((resolve) => setImmediate(resolve));
  return page;
}

test("the browser marks failed builds and disconnection without replacing the previous PDF", async () => {
  let status = { generation: 1, state: "ready" };
  let opens = 0;
  const page = await openPage(
    {
      open: () => {
        opens++;
      },
    },
    () => {
      if (!status) throw new Error("closed");
      return status;
    },
  );
  assert.match(page.banner.textContent, /up to date/);
  status = { generation: 1, state: "failed" };
  await page.poll();
  assert.match(page.banner.textContent, /previous successful build/);
  status = null;
  await page.poll();
  assert.match(page.banner.textContent, /disconnected/);
  assert.equal(opens, 0);
});

test("the browser opens the PDF of a new build at the same page, zoom and scroll position", async () => {
  let generation = 1;
  const opened = [];
  const container = {
    scrollTo(left, top) {
      Object.assign(this, { scrollLeft: left, scrollTop: top });
    },
  };
  const pdfViewer = { container, pagesCount: 9 };
  const show = (page, scale, left, top) => {
    pdfViewer.currentPageNumber = page;
    pdfViewer.currentScaleValue = scale;
    container.scrollTo(left, top);
  };
  let pagesLoaded;
  const page = await openPage(
    {
      pdfViewer,
      eventBus: {
        on: (name, callback) => {
          assert.equal(name, "pagesloaded");
          pagesLoaded = callback;
        },
      },
      // PDF.js shows a new document from its start, once the pages are loaded.
      open: async ({ url }) => {
        opened.push(url);
        setImmediate(() => {
          show(1, "auto", 0, 0);
          pagesLoaded();
        });
      },
    },
    () => ({ generation, state: "ready" }),
  );
  show(7, "1.5", 12, 3400);
  await page.poll();
  assert.deepEqual(opened, []);

  generation = 2;
  await page.poll();
  assert.deepEqual(opened, ["/paper.pdf?v=2"]);
  assert.equal(pdfViewer.currentPageNumber, 7);
  assert.equal(pdfViewer.currentScaleValue, "1.5");
  assert.equal(container.scrollLeft, 12);
  assert.equal(container.scrollTop, 3400);

  await page.poll();
  assert.equal(opened.length, 1);
});
