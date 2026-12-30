// The part of Bun's test runner the tests use (`bun test`), so `tsc` checks
// them without another dependency.
declare module 'bun:test' {
  export const jest: {
    useFakeTimers(): void;
    useRealTimers(): void;
    advanceTimersByTime(ms: number): void;
  };
  export function test(name: string, fn: () => void): void;
  export function expect(value: unknown): {
    toBe(expected: unknown): void;
    toEqual(expected: unknown): void;
    toBeNull(): void;
    toThrow(): void;
    rejects: {toThrow(): Promise<void>};
    toBeLessThanOrEqual(expected: number): void;
  };
}
