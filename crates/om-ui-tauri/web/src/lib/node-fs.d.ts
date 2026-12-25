// Tests read files from disk; these are the calls they need, without `@types/node`.
declare module 'node:fs' {
  export function readFileSync(path: URL): Uint8Array;
  export function readFileSync(path: URL, encoding: 'utf8'): string;
  export function readdirSync(path: URL, options: { recursive: true; encoding: 'utf8' }): string[];
}
