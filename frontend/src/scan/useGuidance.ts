import {useEffect, useEffectEvent, useState} from 'react';
import {sampleFrame, type analyze, type Detection} from './detection';
import {searching, waiting, type Guide, type Guidance} from './guidance';
import {hints} from './hints';

export function useGuidance(
  video: HTMLVideoElement | null,
  stream: MediaStream | undefined,
  guide: Guide,
  auto: boolean,
  blocked: boolean,
  shoot: (page: Detection) => void,
) {
  const [status, setStatus] = useState<Guidance>(waiting);
  const capture = useEffectEvent((page: Detection) => {
    if (auto && !blocked) shoot(page);
  });

  useEffect(() => {
    if (stream) guide.restart(performance.now());
  }, [stream, guide]);

  useEffect(() => {
    guide.reset();
    setStatus(waiting);
    if (!stream || !video || blocked) return;
    const canvas = document.createElement('canvas');
    let worker: Worker | undefined;
    let timeout: number;
    let stale: number;
    let frameCallback: number | undefined;
    let stopped = false;
    function stop() {
      stopped = true;
      worker?.terminate();
      clearTimeout(timeout);
      clearTimeout(stale);
      if (frameCallback !== undefined) video?.cancelVideoFrameCallback(frameCallback);
      canvas.width = canvas.height = 0;
    }
    function fail() {
      stop();
      setStatus({...searching, hint: hints.manual});
    }

    // A live stream's playback clock can advance while the camera is
    // frozen. Only newly presented frames count towards either dwell.
    let previous = -1;
    function nextFrame() {
      if (!video || stopped || video.srcObject !== stream) return;
      if (typeof video.requestVideoFrameCallback === 'function') {
        frameCallback = video.requestVideoFrameCallback(sample);
      } else {
        const current = video.getVideoPlaybackQuality?.().totalVideoFrames || video.currentTime;
        if (current === previous) {
          timeout = window.setTimeout(nextFrame, 100);
          return;
        }
        previous = current;
        sample();
      }
    }

    // Only one frame in flight. Discard results from before a resize,
    // interruption or long processing stall.
    function sample() {
      frameCallback = undefined;
      if (!video || stopped || video.srcObject !== stream) return;
      if (video.readyState < 2) {
        timeout = window.setTimeout(nextFrame, 100);
        return;
      }
      try {
        const start = performance.now();
        const {videoWidth: width, videoHeight: height} = video;
        const frame = sampleFrame(canvas, video, width, height);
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
          clearTimeout(stale);
          stale = window.setTimeout(() => {
            guide.reset();
            setStatus(searching);
          }, 600);
          timeout = window.setTimeout(nextFrame, 150);
        };
        worker!.postMessage({frame, last: guide.last}, [frame.sample.data.buffer]);
      } catch {
        fail();
      }
    }

    try {
      worker = new Worker(new URL('./detect.worker.ts', import.meta.url), {type: 'module'});
      worker.onerror = fail;
      nextFrame();
    } catch {
      fail();
    }
    return stop;
  }, [video, stream, guide, auto, blocked]);
  return status;
}
