export type Json =
  | null
  | boolean
  | string
  | number
  | Json[]
  | { [key: string]: Json };

export function copy<T>(value: T): T {
  if (value === undefined) {
    return value;
  }
  return JSON.parse(
    JSON.stringify(value, (_, item) => {
      if (
        ['function', 'symbol', 'bigint'].includes(typeof item) ||
        (typeof item === 'number' && !Number.isFinite(item))
      ) {
        throw new Error('Expected JSON');
      }
      return item;
    })
  );
}
