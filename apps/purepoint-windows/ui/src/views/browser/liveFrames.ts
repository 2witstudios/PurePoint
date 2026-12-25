// Drawing a live pane's frames, the same for browser tabs and simulators: decode each base64
// JPEG, draw it unless a newer one is already on screen, then ack it so the daemon (which keeps
// at most two frames ahead of the screen) sends the next.
import { useEffect, useLayoutEffect, useRef } from 'react';

/** What a live frame carries for drawing and acking. */
export interface LiveFrame {
  /** Which attach stream sent it: a new stream numbers frames afresh. */
  readonly stream: number;
  readonly seq: number;
  readonly data: string;
}

/** Decodes a frame's base64 JPEG. */
async function decodeFrame(data: string): Promise<HTMLImageElement> {
  const image = new Image();
  image.src = `data:image/jpeg;base64,${data}`;
  await image.decode();
  return image;
}

export interface LiveFramesOptions<F extends LiveFrame> {
  readonly frame: F | null;
  /** The attach stream now live; a new one drops the old stream's pending frames. */
  readonly stream: number;
  /**
   * The live stream right now, read from the session: it moves on before React re-renders, so
   * a decode finishing in between still sees that its frame's stream has ended.
   */
  readonly liveStream: () => number;
  /** Draws a decoded frame (the newest so far). False when there is nowhere to draw it. */
  readonly draw: (image: HTMLImageElement, frame: F) => boolean;
  /** The frame went away (the stream closed): blank the picture. */
  readonly clear: () => void;
  readonly onDrawn: (seq: number) => void;
}

/**
 * Draws each frame, then acks it. A newer frame never cancels an older one's decode (when
 * decoding is slower than frames arrive, that would starve the canvas); `seq` keeps an older
 * frame from painting over a newer one. Only unmounting, a closed stream or a new attach stream
 * (a reconnect, or a replacement) starts a new epoch, which drops pending draws.
 */
export function useLiveFrames<F extends LiveFrame>(options: LiveFramesOptions<F>): void {
  const { frame, stream } = options;
  const drawnSeq = useRef(-1);
  /** Bumped when the stream closes or a new one starts, so an older decode never draws. */
  const epoch = useRef(0);
  /** The attach stream whose frames are on screen. */
  const frameStream = useRef<number | null>(null);
  const unmounted = useRef(false);
  const handlers = useRef(options);
  useLayoutEffect(() => {
    handlers.current = options;
  });

  // A new attach stream starts a new epoch as soon as it is live, before its first frame: a
  // frame of the old stream still decoding then neither draws nor acks on the new one.
  // Declared before the draw effect, so it runs first when both change together.
  useEffect(() => {
    if (stream === frameStream.current) return;
    frameStream.current = stream;
    epoch.current += 1;
    drawnSeq.current = -1;
  }, [stream]);

  useEffect(() => {
    if (frame === null) {
      epoch.current += 1;
      if (drawnSeq.current >= 0) {
        handlers.current.clear();
        drawnSeq.current = -1;
      }
      return;
    }
    const { seq, data } = frame;
    if (frame.stream !== frameStream.current) {
      // A frame from a stream not seen going live yet (the stream effect normally runs
      // first). The old picture stays until this frame replaces it.
      frameStream.current = frame.stream;
      epoch.current += 1;
      drawnSeq.current = -1;
    }
    const startedIn = epoch.current;
    let drawable = true;
    decodeFrame(data)
      .then((image) => {
        const current =
          startedIn === epoch.current && frame.stream === handlers.current.liveStream();
        if (unmounted.current || !current) return;
        if (seq < drawnSeq.current) return; // a newer frame is already on screen
        drawable = handlers.current.draw(image, frame);
        if (drawable) drawnSeq.current = seq;
      })
      .catch(() => undefined)
      .finally(() => {
        // Ack frames this stream sent once handled: drawn, superseded by a newer drawn
        // frame, dropped because the picture was cleared meanwhile, or undecodable. Unacked,
        // it would pin one of only two flow-control slots and stall the pane, so the epoch
        // (which only decides drawing) does not matter here: a frame is acked whenever its
        // stream is still the live one. A frame of an old stream is never acked on the new
        // one, and nothing is acked once the canvas is gone.
        if (unmounted.current || !drawable) return;
        if (frame.stream !== handlers.current.liveStream()) return;
        handlers.current.onDrawn(seq);
      });
  }, [frame]);

  // A layout effect, so the flag flips as the canvas leaves the page, before passive cleanup:
  // a decode settling in between neither draws nor acks.
  useLayoutEffect(() => {
    unmounted.current = false;
    return () => {
      unmounted.current = true;
    };
  }, []);
}
