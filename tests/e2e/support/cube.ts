// A 20 mm closed, outward-wound cube, already centred on the P2S plate.
const vertices = [
  [118, 118, 0], [138, 118, 0], [138, 138, 0], [118, 138, 0],
  [118, 118, 20], [138, 118, 20], [138, 138, 20], [118, 138, 20],
];
const faces: Array<[number[], number[]]> = [
  [[0, 3, 2, 1], [0, 0, -1]], [[4, 5, 6, 7], [0, 0, 1]],
  [[0, 1, 5, 4], [0, -1, 0]], [[3, 7, 6, 2], [0, 1, 0]],
  [[0, 4, 7, 3], [-1, 0, 0]], [[1, 2, 6, 5], [1, 0, 0]],
];
export const cube = {
  name: 'synthetic-20mm.stl',
  mimeType: 'model/stl',
  buffer: Buffer.from([
    'solid studio_fixture',
    ...faces.flatMap(([[a, b, c, d], normal]) => [[a, b, c], [a, c, d]].flatMap(face => [
      `facet normal ${normal.join(' ')}`, 'outer loop', ...face.map(i => `vertex ${vertices[i].join(' ')}`), 'endloop', 'endfacet',
    ])),
    'endsolid studio_fixture', '',
  ].join('\n'), 'ascii'),
};
