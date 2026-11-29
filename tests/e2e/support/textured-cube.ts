export const texturedCubeName = 'Texture palette cube';

// A closed 20 mm cube. The embedded 3×1 RGB PNG has red, blue and purple
// texels (purple is an exact tie). Odd faces use blue, even faces use red,
// except face 11, which uses purple and should remain unassigned.
const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAMAAAABCAIAAACUgoPjAAAAEElEQVR4nGP4zwAE/xsYGgAO/QL/rrvP7gAAAABJRU5ErkJggg==', 'base64');
const vertices = [
  [0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0],
  [0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1],
];
const triangles = [
  [0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [3, 7, 6, 2], [0, 4, 7, 3], [1, 2, 6, 5],
].flatMap(([a, b, c, d]) => [[a, b, c], [a, c, d]]);

function floatBuffer(values: number[]) {
  const bytes = Buffer.alloc(4 * values.length);
  values.forEach((value, i) => bytes.writeFloatLE(value, 4 * i));
  return bytes;
}

function glbChunk(type: 'JSON' | 'BIN\0', data: Buffer, pad: number) {
  const chunk = Buffer.alloc(8 + Math.ceil(data.length / 4) * 4, pad);
  chunk.writeUInt32LE(chunk.length - 8, 0);
  chunk.write(type, 4, 'ascii');
  data.copy(chunk, 8);
  return chunk;
}

const positions = floatBuffer(triangles.flat(2).flatMap(i => vertices[i].map(n => n * 0.02)));
const uv = floatBuffer(triangles.flatMap((_, i) => {
  const u = ((i === 11 ? 2 : i % 2) + 0.5) / 3;
  return [u - 0.05, 0.2, u + 0.05, 0.2, u, 0.8];
}));
const bin = Buffer.concat([positions, uv, png]);
const count = triangles.length * 3;
const json = glbChunk('JSON', Buffer.from(JSON.stringify({
  asset: { version: '2.0' }, scene: 0, scenes: [{ nodes: [0] }], nodes: [{ mesh: 0, name: texturedCubeName }],
  meshes: [{ primitives: [{ attributes: { POSITION: 0, TEXCOORD_0: 1 }, material: 0 }] }],
  materials: [{ pbrMetallicRoughness: { baseColorTexture: { index: 0 } } }],
  textures: [{ source: 0 }], images: [{ bufferView: 2, mimeType: 'image/png' }],
  buffers: [{ byteLength: bin.length }],
  bufferViews: [positions, uv, png].map((part, i) => ({
    buffer: 0, byteOffset: [0, positions.length, positions.length + uv.length][i], byteLength: part.length,
  })),
  accessors: [
    { bufferView: 0, componentType: 5126, count, type: 'VEC3', min: [0, 0, 0], max: [0.02, 0.02, 0.02] },
    { bufferView: 1, componentType: 5126, count, type: 'VEC2' },
  ],
})), 0x20);
const binary = glbChunk('BIN\0', bin, 0);
const header = Buffer.alloc(12);
header.write('glTF');
header.writeUInt32LE(2, 4);
header.writeUInt32LE(header.length + json.length + binary.length, 8);

export const texturedCube = {
  name: 'synthetic-texture-cube.glb', mimeType: 'model/gltf-binary', buffer: Buffer.concat([header, json, binary]),
};
