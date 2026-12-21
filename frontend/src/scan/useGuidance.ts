import {useEffect, useEffectEvent, useState} from 'react';
import {sampleFrame, type analyze, type Detection} from './detection';
import {searching, type Guide, type Guidance} from './guidance';

export function useGuidance(
  video: HTMLVideoElement | null,
  stream: MediaStream | undefined,
  guide: Guide,
  auto: boolean,
  blocked: boolean,
  shoot: (page: Detection) => void,
) {
  const [status, setStatus] = useState<Guidance>(searching);
  const capture = useEffectEvent((page: Detection) => {
    if (auto && !blocked) shoot(page);
  });

  useEffect(() => {
    guide.reset();
    setStatus(searching);
    if (!stream || !video || blocked) return;
    const canvas = document.createElement('canvas');
    let worker: Worker | undefined;
    let timeout: number;
    let stopped = false;
    function stop() {
      stopped = true;
      worker?.terminate();
      clearTimeout(timeout);
      canvas.width = canvas.height = 0;
    }
    function fail() {
      stop();
      setStatus({...searching, hint: 'Guidance unavailable. Capture manually.'});
    }

    // Only one frame in flight. Skip repeated video frames and discard
    // results from before a resize, interruption or long processing stall.
    let previous = -1;
    function sample() {
      if (!video || stopped || video.srcObject !== stream) return;
      if (video.readyState < 2 || video.currentTime === previous) {
        timeout = window.setTimeout(sample, 100);
        return;
      }
      try {
        previous = video.currentTime;
        const {videoWidth: width, videoHeight: height} = video;
        const frame = sampleFrame(canvas, video, width, height);
        const start = performance.now();
        worker!.onmessage = ({data}: MessageEvent<ReturnType<typeof analyze>>) => {
          if (stopped || video.srcObject !== stream) return;
          if (
            width === video.videoWidth &&
            height === video.videoHeight &&
            performance.now() - start < 500 &&
            !document.hidden
          ) {
            const next = guide.update(data.page, data.clear, start);
            setStatus(next);
            if (auto && next.capture && next.page) capture(next.page);
          } else {
            guide.reset();
            setStatus(searching);
          }
          timeout = window.setTimeout(sample, 150);
        };
        worker!.postMessage({frame, last: guide.last}, [frame.sample.data.buffer]);
      } catch {
        fail();
      }
    }

    try {
      worker = new Worker(new URL('./detect.worker.ts', import.meta.url), {type: 'module'});
      worker.onerror = fail;
      sample();
    } catch {
      fail();
    }
    return stop;
  }, [video, stream, guide, auto, blocked]);
  return status;
}
