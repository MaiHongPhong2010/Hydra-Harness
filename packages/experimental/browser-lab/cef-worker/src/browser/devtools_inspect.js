async (ticket, pageUrl, frameUrl, left, top) => {
  globalThis.hydraInspectionTicket = ticket;
  delete globalThis.hydraRevealInspection;
  const deadline = performance.now() + 6500;
  const pending = () => globalThis.hydraInspectionTicket === ticket && performance.now() < deadline;
  const address = url => url?.split('#', 1)[0];
  const pause = () => new Promise(resolve => setTimeout(resolve, 60));
  const waitFor = async read => {
    while (pending()) {
      const value = read();
      if (value) return value;
      await pause();
    }
  };

  // DOM box coordinates belong to the parent renderer. Undo the owner's CSS transform
  // before sending the point to the child renderer.
  const childPoint = (box, width, height, x, y) => {
    const [ax, ay, bx, by, cx, cy, dx, dy] = box;
    const p = ax - bx + cx - dx;
    const q = ay - by + cy - dy;
    const det = (bx - cx) * (dy - cy) - (dx - cx) * (by - cy);
    if (det === 0) return;
    const g = (p * (dy - cy) - (dx - cx) * q) / det;
    const h = ((bx - cx) * q - p * (by - cy)) / det;
    const matrix = new DOMMatrix([
      bx - ax + g * bx, by - ay + g * by, 0, g,
      dx - ax + h * dx, dy - ay + h * dy, 0, h,
      0, 0, 1, 0,
      ax, ay, 0, 1,
    ]);
    const point = matrix.inverse().transformPoint({x, y});
    const u = point.x / point.w;
    const v = point.y / point.w;
    if (u >= 0 && u < 1 && v >= 0 && v < 1) return [u * width, v * height];
  };

  try {
    const SDK = await import('devtools://devtools/bundled/core/sdk/sdk.js');
    const Common = await import('devtools://devtools/bundled/core/common/common.js');
    const manager = SDK.TargetManager.TargetManager.instance();
    const frames = SDK.FrameManager.FrameManager.instance();
    const root = await waitFor(() => manager.primaryPageTarget()?.model(SDK.ResourceTreeModel.ResourceTreeModel)?.mainFrame);
    if (!root || address(root.url) !== address(pageUrl)) return;
    const rootLoader = root.loaderId;
    const rootUnchanged = () => frames.getFrame(root.id)?.loaderId === rootLoader;
    const resolvePoint = async () => {
      let x = left;
      let y = top;
      let target = root.resourceTreeModel().target();

      for (let depth = 0; depth < 8 && pending() && rootUnchanged(); depth++) {
        const {cssVisualViewport: viewport} = await target.pageAgent().invoke_getLayoutMetrics();
        if (!viewport) return;
        const dom = target.domAgent();
        const hit = await dom.invoke_getNodeForLocation({
          x: Math.floor(x / viewport.scale + viewport.pageX),
          y: Math.floor(y / viewport.scale + viewport.pageY),
        });
        if (!hit.backendNodeId) return;
        const {node} = await dom.invoke_describeNode({backendNodeId: hit.backendNodeId});
        const owner = node?.nodeName === 'IFRAME' || node?.nodeName === 'FRAME';
        const child = owner && node.frameId ? await waitFor(() => frames.getFrame(node.frameId)) : null;
        const childTarget = child?.resourceTreeModel().target();
        if (childTarget && childTarget !== target) {
          const {model} = await dom.invoke_getBoxModel({backendNodeId: hit.backendNodeId});
          const {executionContextId} = await childTarget.pageAgent().invoke_createIsolatedWorld({
            frameId: child.id,
            worldName: 'Hydra DevTools inspection',
          });
          if (!model?.content || !executionContextId) return;
          const {result} = await childTarget.runtimeAgent().invoke_evaluate({
            expression: '[innerWidth, innerHeight]', contextId: executionContextId, returnByValue: true,
          });
          const [width, height] = result?.value ?? [];
          if (!(width > 0 && height > 0)) return;
          const point = childPoint(model.content, width, height, x, y);
          if (!point) return;
          [x, y] = point;
          target = childTarget;
          continue;
        }

        const frame = frames.getFrame(hit.frameId);
        if (address(frame?.url) !== address(frameUrl)) return;
        const loader = frame.loaderId;
        const element = await new SDK.DOMModel.DeferredDOMNode(target, hit.backendNodeId).resolvePromise();
        if (element) return {frameId: hit.frameId, loader, element};
        return;
      }
    };

    while (pending() && rootUnchanged()) {
      const resolved = await resolvePoint();
      if (!resolved) {
        await pause();
        continue;
      }
      const {frameId, loader, element} = resolved;
      if (!pending() || !rootUnchanged()) return;
      globalThis.hydraRevealInspection = confirmed => {
        if (confirmed !== ticket || !pending()) return;
        delete globalThis.hydraRevealInspection;
        const live = frames.getFrame(frameId);
        if (rootUnchanged() && live?.loaderId === loader && address(live.url) === address(frameUrl)) {
          void Common.Revealer.reveal(element);
        }
      };
      setTimeout(() => {
        if (globalThis.hydraInspectionTicket === ticket) delete globalThis.hydraRevealInspection;
      }, Math.max(0, deadline - performance.now()));
      console.info(`Hydra DevTools inspection ready ${ticket}`);
      return;
    }
  } catch {
    // Closing DevTools or navigating can dispose the protocol target during hit testing.
  }
}
