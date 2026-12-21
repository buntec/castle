import {analyze} from './detection';

self.onmessage = ({data}: MessageEvent<Parameters<typeof analyze>[0]>) =>
  self.postMessage(analyze(data));
