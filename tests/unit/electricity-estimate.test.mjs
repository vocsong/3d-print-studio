import assert from 'node:assert/strict';
import test from 'node:test';
import { estimateElectricity, usableEstimateTime } from '../../apps/web/src/electricityEstimate.ts';

test('estimates whole-plate kWh and SGD using only the stated assumptions', () => {
  assert.deepEqual(estimateElectricity(3600, '100', '.30'), { kWh: 0.1, sgd: 0.03 });
  assert.deepEqual(estimateElectricity(1800, '500', '0.2'), { kWh: 0.25, sgd: 0.05 });
  assert.deepEqual(estimateElectricity(7200, '125.5', '0'), { kWh: 0.251, sgd: 0 });
});

test('never assumes a duration, electricity rate or average power', () => {
  for (const seconds of [undefined, null, 0, -5, NaN, Infinity, '3600', 2_592_001]) {
    assert.equal(usableEstimateTime(seconds), false);
    assert.equal(estimateElectricity(seconds, '100', '0.3'), null);
  }
  for (const text of ['', ' ', '0x1', '-1', '1e2', 'NaN', '1,000', '1234567', '1.1234567']) {
    assert.equal(estimateElectricity(3600, text, '0.3'), null);
    assert.equal(estimateElectricity(3600, '100', text), null);
  }
  assert.equal(estimateElectricity(3600, '0', '0.3'), null);
});
