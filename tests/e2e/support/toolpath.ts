import { createHash } from 'node:crypto';

// Controlled preview JSON, not a verified native artifact. ID 901 occurs only on travel.
export const previewFixture = {
  schemaVersion: 1, dialect: 'bambu-p2s-gcode-v1', units: 'mm', coordinateSpace: 'machine', plate: 1,
  segmentColumns: ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId'],
  legend: ['Travel', 'Outer wall', 'Sparse infill'], segmentCount: 5, depositionMoveCount: 3,
  layers: [
    { index: 0, z: 0.2, height: 0.2, segments: [[106, 118, 0.2, 118, 118, 0.2, 0, null, 901],
      [118, 118, 0.2, 138, 118, 0.2, 1, 1, 101], [152, 118, 0.2, 172, 118, 0.2, 2, 2, 102]] },
    { index: 1, z: 0.4, height: 0.2, segments: [[142, 118, 0.4, 152, 118, 0.4, 0, null, 101],
      [152, 118, 0.4, 172, 118, 0.4, 1, 2, 102]] },
  ],
};

export function previewBytes(value: unknown = previewFixture) {
  const body = JSON.stringify(value);
  return { body, sha256: createHash('sha256').update(body).digest('hex') };
}
