import type { Scene, SceneObject } from './api';

export type PartOption = { object: SceneObject; partId: string; label: string; filamentId: string | null };
export type PartBinding = { plate: string; objectId: string; partId: string; geometryRevision: string; before: string | null; after: string | null };

const id = /^[A-Za-z0-9_.:-]{1,96}$/;
const filamentId = (object: SceneObject) => object.filamentId ?? null;

export function partOptions(objects: SceneObject[], filaments: Scene['filaments']): PartOption[] {
  const known = new Set(filaments.map(f => f.id));
  return objects.flatMap((object, index) => {
    const { partId } = object, assigned = filamentId(object);
    if (typeof partId !== 'string' || !id.test(partId) || object.printable === false || object.vendorPartRole != null
      || !(object.objectType == null || object.objectType === 'model')
      || !(assigned === null || (typeof assigned === 'string' && known.has(assigned)))) return [];
    const assembly = object.assembly as { rootName?: unknown; path?: { index?: unknown; name?: unknown }[] } | undefined;
    const path = Array.isArray(assembly?.path) ? assembly.path : [];
    const route = path.map(step => step?.index);
    const parents = path.slice(0, -1).map(step => step?.name).filter(name => typeof name === 'string' && name);
    const context = route.length && typeof assembly?.rootName === 'string'
      && route.every((n): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0 && n <= 4095)
      ? ` · ${[assembly.rootName, ...parents].join(' / ')} (${route.map(n => n + 1).join('.')})` : '';
    // Label by placed occurrence. Names and source resources can be shared by
    // several distinct leaves in both the same and repeated build instances.
    return [{ object, partId, label: `Part ${index + 1} · ${object.name}${context}`, filamentId: assigned }];
  });
}

export function partChange(base: Scene, draft: Scene, plate: string, before: PartOption) {
  const { object, partId } = before;
  const { objectId, geometryRevision } = object;
  if (!Array.isArray(draft?.objects) || !Array.isArray(draft.plates) || !Array.isArray(draft.filaments)
    || draft.objects.length !== base.objects.length || draft.plates.length !== base.plates.length
    || draft.filaments.length !== base.filaments.length || !base.filaments.every((f, i) => {
      const next = draft.filaments[i];
      return next?.id === f.id && next.color === f.color && next.material === f.material && next.name === f.name;
    })
    || !base.plates.every((p, i) => draft.plates[i]?.id === p.id
      && Array.isArray(draft.plates[i].objectIds) && p.objectIds.length === draft.plates[i].objectIds.length
      && p.objectIds.every((key, j) => key === draft.plates[i].objectIds[j]))) return;
  const staged = new Map(draft.objects.map(o => [o?.objectId, o]));
  const edited = staged.get(objectId);
  if (!edited || staged.size !== base.objects.length || base.objects.some(original => {
    const copy = staged.get(original.objectId);
    return !copy || copy.partId !== original.partId || copy.geometryRevision !== original.geometryRevision || copy.meshAssetId !== original.meshAssetId
      || !Array.isArray(copy.matrix) || copy.matrix.length !== original.matrix.length || original.matrix.some((n, i) => n !== copy.matrix[i])
      || (original.objectId !== objectId && filamentId(copy) !== filamentId(original));
  })) return;
  const value = filamentId(edited);
  if (!(value === null || (typeof value === 'string' && draft.filaments.some(f => f?.id === value))) || value === before.filamentId) return;
  const binding: PartBinding = { plate, objectId, partId, geometryRevision, before: before.filamentId, after: value };
  return { binding, label: before.label };
}

export function samePartChange(a: PartBinding, b: PartBinding) {
  return a.plate === b.plate && a.objectId === b.objectId && a.partId === b.partId && a.geometryRevision === b.geometryRevision
    && a.before === b.before && a.after === b.after;
}
