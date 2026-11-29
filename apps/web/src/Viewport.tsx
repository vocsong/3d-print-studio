import { useEffect, useRef, useState } from 'react';
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { Box, Crosshair, Maximize, Mouse, Move, RotateCcw } from 'lucide-react';
import { assetUrl } from './api';
import type { SceneObject } from './api';

function dispose(node: THREE.Object3D) {
  node.traverse((obj) => {
    if (!(obj instanceof THREE.Mesh)) return;
    obj.geometry.dispose();
    for (const mat of Array.isArray(obj.material) ? obj.material : [obj.material]) {
      for (const val of Object.values(mat)) if (val instanceof THREE.Texture) val.dispose();
      mat.dispose();
    }
  });
}

export type ViewportPick = { kind: 'object'; objectId: string } | { kind: 'surface'; objectId: string; point: number[]; face?: number };
type Props = { objects: SceneObject[]; selected?: string; selectedFaces?: number[]; onSelect: (pick: ViewportPick) => void;
  onMove?: (id: string, offset: number[]) => void; revision: number; preview?: boolean; coarse: boolean; outlineOnly: boolean };
export default function Viewport({ objects, selected, selectedFaces, onSelect, onMove, revision, preview, coarse, outlineOnly }: Props) {
  const root = useRef<HTMLDivElement>(null);
  const actions = useRef<{ reset: () => void; fit: () => void; top: () => void } | null>(null);
  const latest = useRef(onSelect);
  latest.current = onSelect;
  const [status, setStatus] = useState('');
  const [moveMode, setMoveMode] = useState(false);
  const interaction = useRef({ moveMode, onMove });
  interaction.current = { moveMode: moveMode && !!onMove, onMove };
  const members = objects.map((o) => o.objectId + o.previewAssetId + o.matrix.join(',')).join('|');
  const active = useRef<((selected: string | undefined, faces?: number[]) => void) | null>(null);
  const latestSelection = useRef({ selected, selectedFaces });
  latestSelection.current = { selected, selectedFaces };

  useEffect(() => {
    const container = root.current;
    if (!container) return;
    setStatus('');
    let renderer: THREE.WebGLRenderer;
    try { renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: 'low-power' }); }
    catch { setStatus('3D rendering is unavailable on this device. Use the Objects list to work with exact dimensions.'); return; }
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, coarse ? 1.25 : 1.65));
    renderer.outputColorSpace = THREE.SRGBColorSpace;
    renderer.domElement.setAttribute('aria-label', 'Interactive 3D model view');
    container.append(renderer.domElement);
    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(37, 1, 0.5, 6_000_000);
    camera.up.set(0, 0, 1);
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = false;
    controls.maxDistance = 2_000_000;
    controls.minDistance = 0.5;
    const modelRoot = new THREE.Group();
    scene.add(modelRoot);
    const grid = new THREE.GridHelper(256, 32, 0x546861, 0x2c3b3c);
    grid.rotation.x = Math.PI / 2;
    grid.position.set(128, 128, 0);
    scene.add(grid);
    const outline = new THREE.LineLoop(new THREE.BufferGeometry().setFromPoints([
      new THREE.Vector3(0,0,0), new THREE.Vector3(256,0,0), new THREE.Vector3(256,256,0), new THREE.Vector3(0,256,0),
    ]), new THREE.LineBasicMaterial({ color: 0x80a298 }));
    scene.add(outline, new THREE.HemisphereLight(0xe3fff7, 0x4c4548, 2.3));
    const lamp = new THREE.DirectionalLight(0xfaffe8, 2.6);
    lamp.position.set(110, -180, 220);
    scene.add(lamp);
    let box: THREE.BoxHelper | undefined;
    let highlight: THREE.Mesh | undefined;
    let gone = false, frame = 0;
    const render = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(() => { if (!gone) renderer.render(scene, camera); }); };
    function setView(fit: boolean, top = false) {
      const bounds = new THREE.Box3().setFromObject(modelRoot);
      const centre = fit && !bounds.isEmpty() ? bounds.getCenter(new THREE.Vector3()) : new THREE.Vector3(128, 128, 8);
      const radius = fit && !bounds.isEmpty() ? Math.max(12, bounds.getSize(new THREE.Vector3()).length()) * 1.55 : 490;
      controls.target.copy(centre);
      camera.position.copy(top ? new THREE.Vector3(0, -.01, radius) : new THREE.Vector3(.52, -.68, .58).multiplyScalar(radius)).add(centre);
      controls.update(); render();
    }
    function identify(target: string | undefined, selectedTriangles?: number[]) {
      if (box) { scene.remove(box); box.geometry.dispose(); (box.material as THREE.Material).dispose(); box = undefined; }
      if (highlight) { highlight.removeFromParent(); dispose(highlight); highlight = undefined; }
      const item = modelRoot.children.find(child => child.userData.objectId === target);
      if (item) { box = new THREE.BoxHelper(item, preview ? 0xf0c37e : 0xa4edcd); scene.add(box); }
      const exact = item?.userData.faceMesh as THREE.Mesh | undefined;
      if (exact && selectedTriangles?.length && !preview) {
        const p = exact.geometry.getAttribute('position');
        const points: number[] = [];
        for (const f of selectedTriangles.slice(0, 3000)) if (f >= 0 && 3 * f + 2 < p.count) {
          for (let i = 3 * f; i < 3 * f + 3; ++i) points.push(p.getX(i), p.getY(i), p.getZ(i));
        }
        if (points.length) {
          const geom = new THREE.BufferGeometry();
          geom.setAttribute('position', new THREE.Float32BufferAttribute(points, 3));
          highlight = new THREE.Mesh(geom, new THREE.MeshBasicMaterial({ color: 0xf2c68e, polygonOffset: true, polygonOffsetFactor: -2, polygonOffsetUnits: -2, side: THREE.DoubleSide }));
          highlight.raycast = () => undefined;
          exact.add(highlight);
        }
      }
      render();
    }
    active.current = identify;
    actions.current = { reset: () => setView(false), fit: () => setView(true), top: () => setView(true, true) };
    const resize = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      if (!width || !height) return;
      renderer.setSize(width, height, false); camera.aspect = width / height; camera.updateProjectionMatrix(); render();
    });
    resize.observe(container);
    controls.addEventListener('change', render);
    const raycaster = new THREE.Raycaster();
    let down = [0, 0];
    let drag: { pointer: number; object: THREE.Object3D; matrix: THREE.Matrix4; point: THREE.Vector3; plane: THREE.Plane; offset: THREE.Vector3; auto: boolean } | null = null;
    function rayAt(event: PointerEvent) {
      const rect = renderer.domElement.getBoundingClientRect();
      camera.updateMatrixWorld();
      raycaster.setFromCamera(new THREE.Vector2(2 * (event.clientX - rect.left) / rect.width - 1, 1 - 2 * (event.clientY - rect.top) / rect.height), camera);
    }
    function hit(event: PointerEvent) {
      rayAt(event);
      modelRoot.updateMatrixWorld(true);
      const collision = raycaster.intersectObjects(modelRoot.children, true)[0];
      let item: THREE.Object3D | null = collision?.object || null;
      while (item && !item.userData.objectId) item = item.parent;
      return { item, collision };
    }
    const press = (event: PointerEvent) => {
      down = [event.clientX, event.clientY];
      if (event.button !== 0 || drag || preview || !interaction.current.moveMode) return;
      const { item, collision } = hit(event);
      if (!item || Math.abs(raycaster.ray.direction.z) < .1) return;
      const plane = new THREE.Plane(new THREE.Vector3(0, 0, 1), -collision.point.z);
      drag = { pointer: event.pointerId, object: item, matrix: item.matrix.clone(), point: collision.point, plane, offset: new THREE.Vector3(), auto: item.matrixAutoUpdate };
      item.matrixAutoUpdate = false;
      controls.enabled = false;
      renderer.domElement.setPointerCapture(event.pointerId);
      event.stopImmediatePropagation();
      latest.current({ kind: 'object', objectId: item.userData.objectId });
    };
    const motion = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.pointer) return;
      rayAt(event);
      const next = raycaster.ray.intersectPlane(drag.plane, new THREE.Vector3());
      if (!next) return;
      drag.offset.copy(next).sub(drag.point).setZ(0);
      const transform = new THREE.Matrix4().makeTranslation(drag.offset.x, drag.offset.y, 0).multiply(drag.matrix);
      drag.object.matrix.copy(transform);
      drag.object.matrixWorldNeedsUpdate = true;
      box?.update(); render();
    };
    const finish = (event: PointerEvent, apply: boolean) => {
      if (!drag || event.pointerId !== drag.pointer) return false;
      const gesture = drag;
      drag = null;
      gesture.object.matrix.copy(gesture.matrix);
      gesture.object.matrixAutoUpdate = gesture.auto;
      gesture.object.matrixWorldNeedsUpdate = true;
      controls.enabled = true;
      box?.update(); render();
      if (renderer.domElement.hasPointerCapture(event.pointerId)) renderer.domElement.releasePointerCapture(event.pointerId);
      if (apply && gesture.offset.length() >= .08) interaction.current.onMove?.(gesture.object.userData.objectId, gesture.offset.toArray().map(n => Math.round(n * 100) / 100));
      return true;
    };
    const release = (ev: PointerEvent) => {
      if (finish(ev, true) || ev.button !== 0 || Math.hypot(ev.clientX - down[0], ev.clientY - down[1]) > 5) return;
      const { item, collision } = hit(ev);
      if (!item || !collision) return;
      const objectId = item.userData.objectId;
      // A proxy intersection can drive selection or a drag, not a surface pick.
      if (outlineOnly || preview) latest.current({ kind: 'object', objectId });
      else latest.current({ kind: 'surface', objectId, point: collision.point.toArray(),
        face: item.userData.faceMesh === collision.object ? collision.faceIndex ?? undefined : undefined });
    };
    const cancel = (event: PointerEvent) => finish(event, false);
    renderer.domElement.addEventListener('pointerdown', press, true);
    renderer.domElement.addEventListener('pointermove', motion);
    renderer.domElement.addEventListener('pointerup', release);
    renderer.domElement.addEventListener('pointercancel', cancel);
    setView(false);
    const controller = new AbortController();
    const loader = new GLTFLoader();
    Promise.allSettled(objects.map(async (obj) => {
      if (outlineOnly) {
        const corners = obj.bounds as [number[], number[]] | undefined;
        if (!Array.isArray(corners) || corners.length !== 2 || corners.flat().length !== 6 || !corners.flat().every(Number.isFinite)) return;
        const envelope = new THREE.Mesh(new THREE.BoxGeometry(...obj.dimensions.map(n => Math.max(0.01, n)) as [number, number, number]),
          new THREE.MeshBasicMaterial({ color: 0x93c6b5, transparent: true, opacity: .48, wireframe: true }));
        envelope.position.fromArray(corners[0].map((n, index) => (n + corners[1][index]) * .5));
        envelope.userData.objectId = obj.objectId;
        modelRoot.add(envelope);
        return;
      }
      const response = await fetch(assetUrl(obj.previewAssetId), { credentials: 'same-origin', signal: controller.signal });
      if (!response.ok) throw new Error('Preview inaccessible');
      const loaded = await loader.parseAsync(await response.arrayBuffer(), '');
      if (gone) { dispose(loaded.scene); return; }
      const transform = new THREE.Group();
      transform.userData.objectId = obj.objectId;
      // Geometry previews use one unindexed, authoritative-order primitive.
      // Fail closed rather than treating a future simplified preview as editable.
      const meshes: THREE.Mesh[] = [];
      loaded.scene.traverse(node => { if (node instanceof THREE.Mesh) meshes.push(node); });
      const stats = obj.geometryReport as { triangles?: number } | undefined;
      if (meshes.length === 1 && !meshes[0].geometry.index && meshes[0].geometry.getAttribute('position').count === 3 * Number(stats?.triangles)) transform.userData.faceMesh = meshes[0];
      transform.matrixAutoUpdate = false;
      transform.matrix.set(...obj.matrix as Parameters<THREE.Matrix4['set']>);
      loaded.scene.rotation.set(Math.PI / 2, 0, 0); loaded.scene.scale.setScalar(1000);
      transform.add(loaded.scene); modelRoot.add(transform);
    })).then(results => {
      if (gone) return;
      identify(latestSelection.current.selected, latestSelection.current.selectedFaces);
      if (objects.length) setView(true);
      if (results.some(r => r.status === 'rejected')) setStatus('Some model previews could not be loaded. Geometry and object dimensions remain available.');
    });
    return () => {
      gone = true; controller.abort(); cancelAnimationFrame(frame); resize.disconnect(); controls.dispose();
      renderer.domElement.removeEventListener('pointerdown', press, true); renderer.domElement.removeEventListener('pointerup', release);
      renderer.domElement.removeEventListener('pointermove', motion); renderer.domElement.removeEventListener('pointercancel', cancel);
      dispose(modelRoot); grid.geometry.dispose(); (grid.material as THREE.Material).dispose(); outline.geometry.dispose(); outline.material.dispose();
      box?.geometry.dispose(); if (box) (box.material as THREE.Material).dispose(); renderer.dispose(); renderer.domElement.remove();
      active.current = null; actions.current = null;
    };
  // Reconstruct only when a member identity, preview or transform changes; selection has a separate subscription.
  }, [members, preview, outlineOnly, coarse, revision]);
  useEffect(() => { active.current?.(selected, selectedFaces); }, [selected, selectedFaces]);

  return <div className="viewport">
    <div className="viewport-canvas" ref={root} />
    <div className="viewport-head"><span><span className="live-dot" /> {outlineOnly ? 'REDUCED PREVIEW · BOUNDING BOXES' : preview ? 'EDIT PREVIEW' : 'MODEL VIEW'}</span><span>256 × 256 mm BED REFERENCE</span></div>
    {!objects.length && !status && <div className="viewport-empty"><Box size={24} /><strong>Your plate is empty</strong><span>Import a model or create a template.</span></div>}
    {status && <div className="viewport-empty" role="status"><Box size={22} />{status}</div>}
    <div className="viewport-bottom"><div className="view-tools"><button className="icon" type="button" title="Drag an object to preview a move" aria-label="Move on plate" aria-pressed={moveMode && !!onMove} disabled={!onMove || preview || !objects.length || !!status} onClick={() => setMoveMode(active => !active)}><Move size={17}/></button><button className="icon" title="Reset view" aria-label="Reset view" onClick={() => actions.current?.reset()}><RotateCcw size={17}/></button><button className="icon" title="Fit objects" aria-label="Fit objects" onClick={() => actions.current?.fit()}><Maximize size={17}/></button><button className="icon" title="Top view" aria-label="Top view" onClick={() => actions.current?.top()}><Crosshair size={17}/></button></div><span><Mouse size={14}/> {moveMode && onMove && !preview ? 'Drag object to preview move' : 'Drag to orbit · Scroll to zoom'}</span><div className="axis"><b>X</b><b>Y</b><b>Z</b></div></div>
  </div>;
}
