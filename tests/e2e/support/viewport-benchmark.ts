// Serialized by Playwright into the already-mounted Studio viewport. None of
// this instrumentation is shipped with the app.
declare global {
  interface HTMLCanvasElement {
    studioBenchmark?: ReturnType<typeof installViewportProbe>;
  }
}

export function installViewportProbe(node: Element, expected: { objects: number; trianglesPerObject: number }) {
  if (!(node instanceof HTMLCanvasElement)) throw new Error('Expected the Studio canvas');
  const canvas = node;
  const gl = canvas.getContext('webgl2');
  if (!gl || gl.isContextLost()) throw new Error('Studio WebGL2 is unavailable');
  const rendererInfo = gl.getExtension('WEBGL_debug_renderer_info');
  const drawArrays = gl.drawArrays.bind(gl);
  const animationFrame = window.requestAnimationFrame.bind(window);
  let draws: { matching: number; other: number } | undefined;
  let fullSceneSeen = false;
  let pointer: PointerEvent | undefined;
  type Window = { start: number; end: number; submissions: Array<{ atMs: number; rafMs: number }>; incomplete: number };
  let dispatching: Window | undefined;

  gl.drawArrays = (mode, first, count) => {
    drawArrays(mode, first, count);
    if (!draws || mode !== gl.TRIANGLES) return;
    if (first === 0 && count === expected.trianglesPerObject * 3) draws.matching++;
    else draws.other++;
  };
  window.requestAnimationFrame = callback => {
    // The current OrbitControls change listener schedules the Studio render
    // synchronously from pointermove. Don't attribute idle/resizes to orbit.
    const orbit = dispatching;
    if (!orbit && fullSceneSeen) return animationFrame(callback);
    return animationFrame(rafMs => {
      const batch = draws = { matching: 0, other: 0 };
      try { callback(rafMs); } finally { draws = undefined; }
      const full = batch.matching === expected.objects && batch.other === 0;
      fullSceneSeen ||= full;
      if (!orbit) return;
      const atMs = performance.now();
      if (atMs < orbit.start || atMs >= orbit.end) return;
      if (!full) orbit.incomplete++;
      else if (orbit.submissions.at(-1)?.rafMs !== rafMs) orbit.submissions.push({ atMs, rafMs });
    });
  };
  canvas.addEventListener('pointerdown', event => { if (event.isTrusted) pointer = event; }, { once: true });

  const probe = {
    ready: () => fullSceneSeen,
    environment: () => {
      const { width, height } = canvas.getBoundingClientRect();
      return {
        webgl: gl.getParameter(gl.VERSION) as string,
        vendor: rendererInfo ? gl.getParameter(rendererInfo.UNMASKED_VENDOR_WEBGL) as string : null,
        renderer: rendererInfo ? gl.getParameter(rendererInfo.UNMASKED_RENDERER_WEBGL) as string : null,
        antialias: gl.getContextAttributes()?.antialias,
        coarsePointer: matchMedia('(pointer: coarse)').matches,
        viewportCssPx: [innerWidth, innerHeight],
        devicePixelRatio,
        canvasCssPx: [width, height],
        drawingBufferPx: [gl.drawingBufferWidth, gl.drawingBufferHeight],
      };
    },
    async orbit(warmupMs: number, measureMs: number, pointerType: string) {
      if (!fullSceneSeen || !pointer || pointer.pointerType !== pointerType || !canvas.hasPointerCapture(pointer.pointerId)) {
        throw new Error('A trusted, captured orbit pointer and a full Studio scene are required');
      }
      const { pointerId, clientX, clientY } = pointer;
      const rect = canvas.getBoundingClientRect();
      const xAmplitude = Math.floor(Math.min(80, clientX - Math.max(0, rect.left), Math.min(innerWidth, rect.right) - clientX) - 1);
      const yAmplitude = Math.floor(Math.min(24, clientY - Math.max(0, rect.top), Math.min(innerHeight, rect.bottom) - clientY) - 1);
      if (xAmplitude < 16 || yAmplitude < 8) throw new Error('Not enough visible Studio canvas to orbit');
      const begun = performance.now();
      const window: Window = { start: begun + warmupMs, end: begun + warmupMs + measureMs, submissions: [], incomplete: 0 };
      const inputTimerMs = 8, pathPeriodMs = 1800;
      let inputMoves = 0, lastX = clientX, lastY = clientY;
      await new Promise<void>(resolve => {
        const timer = setInterval(() => {
          const now = performance.now();
          if (now >= window.end) {
            clearInterval(timer);
            resolve();
            return;
          }
          const phase = 2 * Math.PI * (now - begun) / pathPeriodMs;
          const x = Math.round(clientX + xAmplitude * Math.sin(phase));
          const y = Math.round(clientY + yAmplitude * Math.sin(2 * phase));
          if (x === lastX && y === lastY) return;
          lastX = x; lastY = y;
          if (now >= window.start) { dispatching = window; inputMoves++; }
          try {
            // Keep the trusted mouse/touch contact held; drive only moves in-page
            // so host-side Playwright round trips don't pace the renderer.
            canvas.dispatchEvent(new PointerEvent('pointermove', {
              bubbles: true, pointerId, pointerType, isPrimary: true, buttons: 1, button: -1, clientX: x, clientY: y,
            }));
          } finally { dispatching = undefined; }
        }, inputTimerMs);
      });
      if (gl.isContextLost() || !canvas.isConnected || !canvas.hasPointerCapture(pointerId)) throw new Error('The viewport or orbit contact was lost');
      return {
        warmupMs, measureMs, pointerType, inputMoves, inputTimerMs, pathPeriodMs, amplitudeCssPx: [xAmplitude, yAmplitude],
        incompleteOrbitCallbacks: window.incomplete,
        submissionOffsetsMs: window.submissions.map(s => s.atMs - window.start),
      };
    },
  };
  canvas.studioBenchmark = probe;
  return probe;
}
