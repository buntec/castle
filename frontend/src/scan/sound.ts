import {useEffect, useRef, useState} from 'react';
import {readStored, writeStored} from '../storage';
import type {CameraState, Receipt} from './link';

const SOUND_KEY = 'castle-scan-sound';
export type Outcome = 'accepted' | 'failed';

type PhoneState = {
  connected: boolean;
  pending: number | null;
  capture: number | null;
  camera: {version: number; state: CameraState} | null;
};

// One sound per outcome, however often a poll repeats it. A page can sound
// failed while it is retried and accepted once it arrives.
export class Cues {
  private underway = false;
  private retried = 0;
  private failure = 0; // The camera version last reported as failed.
  private settled = false;

  // The desktop requested a shot, or cancelled one by changing mode.
  // A new shot reuses the page number of one that never arrived.
  requested() {
    this.underway = true;
    this.retried = 0;
  }
  cancel() {
    this.underway = false;
    this.retried = 0;
  }

  // Without a receipt for this page, the read failed and will be retried.
  transfer(seq: number, receipt?: Receipt): Outcome | undefined {
    if (receipt?.seq !== seq) return this.retry(seq);
    this.underway = false;
    this.settled = true;
    return receipt.accepted ? 'accepted' : 'failed';
  }

  status(
    {connected, pending, capture, camera}: PhoneState,
    seq: number,
    missed = false,
  ): Outcome | undefined {
    const {underway} = this;
    const state = camera?.state;
    const sending = state === 'sending' || state === 'retrying';
    // The phone can still report the last transfer, or even its retry,
    // until it sees the receipt.
    if (pending || !sending) this.settled = false;
    const current = sending && !this.settled;
    if (connected && !pending && state === 'capturing') this.retried = 0;
    this.underway = connected && (!!pending || !!capture || state === 'capturing' || current);
    if (missed) return 'failed';
    if (!connected) return underway ? this.retry(seq) : undefined;
    if (state === 'retrying' && current) return this.retry(seq);
    if (camera && state === 'failed' && camera.version !== this.failure) {
      this.failure = camera.version;
      return 'failed';
    }
    if (underway && (state === 'paused' || state === 'error')) return 'failed';
  }

  ended(): Outcome | undefined {
    const {underway} = this;
    this.underway = false;
    return underway ? 'failed' : undefined;
  }

  private retry(seq: number): Outcome | undefined {
    if (seq <= this.retried) return;
    this.retried = seq;
    return 'failed';
  }
}

// Told apart by direction, pitch, length and timbre: two short high notes
// going up, or two long low buzzes going down.
const tones = {
  accepted: {type: 'sine', gain: 0.25, length: 0.1, notes: [880, 1319]},
  failed: {type: 'square', gain: 0.1, length: 0.24, notes: [294, 196]},
} as const;

export class Sounds {
  private context?: AudioContext;
  private output?: GainNode;
  private closed = false;

  constructor(
    private enabled: boolean,
    private create = () => new AudioContext(),
  ) {}

  // Browsers keep audio suspended until the user interacts with the page.
  // Call on gestures too, as only those can lift the block.
  async unlock() {
    if (!this.enabled || this.closed) return;
    try {
      const context = (this.context ??= this.create());
      if (context.state !== 'running') await context.resume();
      return context;
    } catch {
      // No audio here. The panel shows the same outcome.
    }
  }

  async play(outcome: Outcome) {
    // A blocked resume can settle at a much later click. Skip a stale sound.
    let late = false;
    const timer = setTimeout(() => (late = true), 500);
    const context = await this.unlock();
    clearTimeout(timer);
    // Switching off and on meanwhile replaces the context.
    if (late || !context || context !== this.context || context.state !== 'running') return;
    this.output?.disconnect();
    const output = context.createGain();
    this.output = output;
    output.connect(context.destination);
    const {type, gain, length, notes} = tones[outcome];
    notes.forEach((frequency, i) => {
      const start = context.currentTime + i * length;
      const end = start + length;
      const note = context.createOscillator();
      const envelope = context.createGain();
      note.type = type;
      note.frequency.value = frequency;
      // Ramp both ends of each note to avoid clicks.
      envelope.gain.setValueAtTime(0, start);
      envelope.gain.linearRampToValueAtTime(gain, start + 0.01);
      envelope.gain.setValueAtTime(gain, end - 0.04);
      envelope.gain.linearRampToValueAtTime(0, end);
      note.connect(envelope).connect(output);
      note.start(start);
      note.stop(end);
    });
  }

  enable(on: boolean) {
    this.enabled = on;
    if (on) void this.play('accepted');
    else this.stop();
  }

  close() {
    this.closed = true;
    this.stop();
  }

  private stop() {
    void this.context?.close().catch(() => {});
    this.context = this.output = undefined;
  }
}

export function useSounds(active: boolean) {
  const [enabled, setEnabled] = useState(() => readStored(SOUND_KEY) !== 'off');
  // Storage may refuse the choice. Keep it for the next pairing regardless.
  const choice = useRef(enabled);
  const sounds = useRef<Sounds | null>(null);
  useEffect(() => {
    if (!active) return;
    const current = new Sounds(choice.current);
    sounds.current = current;
    const unlock = () => void current.unlock();
    document.addEventListener('click', unlock, true);
    document.addEventListener('keydown', unlock, true);
    return () => {
      document.removeEventListener('click', unlock, true);
      document.removeEventListener('keydown', unlock, true);
      sounds.current = null;
      current.close();
    };
  }, [active]);
  return {
    enabled,
    enable(on: boolean) {
      setEnabled(on);
      choice.current = on;
      writeStored(SOUND_KEY, on ? 'on' : 'off');
      sounds.current?.enable(on);
    },
    play(outcome?: Outcome) {
      if (outcome) void sounds.current?.play(outcome);
    },
  };
}
