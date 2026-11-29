// The model uses the slice's saved estimate and two explicit local assumptions.
// It does not infer power from the printer, profile, toolpaths, or material use.
export function usableEstimateTime(seconds: unknown): seconds is number {
  return typeof seconds === 'number' && Number.isFinite(seconds) && seconds > 0 && seconds <= 30 * 86400;
}

function decimal(text: string): number | null {
  // A bounded human-entered decimal, not JS coercion (blank, hex or exponent).
  return /^(?:[0-9]{1,6}(?:\.[0-9]{1,6})?|\.[0-9]{1,6})$/.test(text) ? Number(text) : null;
}

export function estimateElectricity(seconds: unknown, wattsText: string, rateText: string) {
  const watts = decimal(wattsText), rate = decimal(rateText);
  if (!usableEstimateTime(seconds) || watts === null || watts <= 0 || rate === null) return null;
  const kWh = (seconds / 3600) * (watts / 1000);
  return { kWh, sgd: kWh * rate };
}
