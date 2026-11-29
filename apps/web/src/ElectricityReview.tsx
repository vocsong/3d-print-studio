import { useState } from 'react';
import { estimateElectricity, usableEstimateTime } from './electricityEstimate';

const kWh = new Intl.NumberFormat('en-SG', { maximumFractionDigits: 4 });
const sgd = new Intl.NumberFormat('en-SG', { style: 'currency', currency: 'SGD', currencyDisplay: 'code' });

export function ElectricityReview({ seconds }: { seconds?: number }) {
  const [watts, setWatts] = useState('');
  const [rate, setRate] = useState('');
  const estimate = estimateElectricity(seconds, watts, rate);
  return <details className="details"><summary>Estimate electricity cost</summary>
    <div className="stack">
      <p className="muted small">Uses the whole-plate time estimate × your assumed average power × your electricity rate, with unit conversion. Not measured consumption or a bill. Display filters don’t change it, and the inputs aren’t saved.</p>
      {!usableEstimateTime(seconds) ? <p className="muted small" role="status">Unavailable: the saved slice has no usable time estimate.</p> : <>
        <label>Average power (W)<input type="number" min="0" step="any" inputMode="decimal" autoComplete="off" value={watts} onChange={e => setWatts(e.target.value)}/></label>
        <label>Electricity rate (SGD/kWh)<input type="number" min="0" step="any" inputMode="decimal" autoComplete="off" value={rate} onChange={e => setRate(e.target.value)}/></label>
        <div className="small" role="status">{estimate ? <>
          <div>Modeled energy: {estimate.kWh < .0001 ? 'less than 0.0001' : kWh.format(estimate.kWh)} kWh</div>
          <div>Modeled electricity cost: {estimate.sgd > 0 && estimate.sgd < .01 ? `less than ${sgd.format(.01)}` : sgd.format(estimate.sgd)}</div>
        </> : 'Enter a positive average power and a nonnegative rate as decimal values.'}</div>
      </>}
    </div>
  </details>;
}
