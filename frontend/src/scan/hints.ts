// What the camera can tell the user. A paired phone sends only the code, and
// the relay accepts no others (`Hint` in src/web/scan.rs). One line each: a
// test there reads this list.
export const hints = {
  edges: 'Show all four edges against a darker background',
  back: 'Move back to leave room around the edges',
  face: 'Face the page toward the camera',
  closer: 'Move closer',
  light: 'Add more light',
  glare: 'Tilt away from glare',
  focus: 'Check focus and text contrast',
  still: 'Hold still',
  replace: 'Remove or replace the page',
  ready: 'Ready',
  small: 'Ready · OCR may miss text',
  manual: 'Guidance unavailable. Capture manually.',
  denied: 'Allow camera access in browser and system settings, then retry.',
  missing: 'Camera unavailable. Connect a camera or choose another one.',
  interrupted: 'Camera interrupted. Close other camera apps and retry.',
  insecure: 'Open Castle over HTTPS or localhost to use the camera.',
  unsupported: 'Open Castle in a browser with camera support.',
} as const;

export type HintCode = keyof typeof hints;
export type Hint = (typeof hints)[HintCode];

export function hintCode(text: Hint) {
  return (Object.keys(hints) as HintCode[]).find((code) => hints[code] === text)!;
}
