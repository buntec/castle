import {useImage} from './PageEditor';
import type {Page} from './pages';

// Show the untouched frame, not the edited page, so a cut-off edge or
// blurred print stays visible. Mount with the page ID as key: the thumbnail
// stands in while the full frame decodes, never the previous capture.
export function LastCapture({page, label}: {page: Page; label: string}) {
  const image = useImage(page.original);
  const {width, height, detectedCorners, thumbnail} = page;
  const fill = {position: 'absolute', inset: 0, width: '100%', height: '100%'} as const;
  return (
    <section style={{position: 'relative', minHeight: 0}}>
      <img
        ref={image}
        alt={label}
        draggable={false}
        style={{
          ...fill,
          objectFit: 'contain',
          background: `url(${thumbnail}) center / contain no-repeat`,
        }}
      />
      {detectedCorners && (
        <svg
          aria-hidden="true"
          viewBox={`0 0 ${width} ${height}`}
          style={{...fill, pointerEvents: 'none'}}>
          <polygon
            points={detectedCorners.map((p) => `${p.x},${p.y}`).join(' ')}
            fill="none"
            stroke="var(--color-text-success)"
            strokeWidth={3}
            vectorEffect="non-scaling-stroke"
          />
        </svg>
      )}
    </section>
  );
}
