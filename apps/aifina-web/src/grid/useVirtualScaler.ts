export const CAP_PX = 10_000_000;

// Scale scroll travel only. The viewport and every displayed row stay at native size.
export function useVirtualScaler(count: number, height: number, viewport: number) {
  const size = count * height;
  const pixels = Math.min(size, CAP_PX);
  const travel = Math.max(0, pixels - viewport);
  const ratio = travel ? (size - viewport) / travel : 1;
  return {
    pixels,
    logical: (offset: number) => Math.round(Math.min(travel, Math.max(0, offset)) * ratio),
    physical: (row: number) => Math.min(travel, Math.max(0, Math.ceil(row * height / ratio))),
  };
}
