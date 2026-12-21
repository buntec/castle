import {lazy, Suspense, useCallback, useLayoutEffect, useState} from 'react';
import {flushSync} from 'react-dom';
import {access} from '../tailnet';

const Phone = lazy(() =>
  import('./Phone').catch(() => ({
    default: function Failed({clear}: {clear: () => void}) {
      useLayoutEffect(clear, [clear]);
      return (
        <main>
          Could not load the phone scanner. Check your connection, reload and scan a new QR code.
        </main>
      );
    },
  })),
);

function readCode() {
  return location.protocol === 'https:' &&
    access() === 'tailnet' &&
    /^#[a-f0-9]{64}\.[a-f0-9]{64}$/.test(location.hash)
    ? location.hash
    : '';
}

// Clear the fragment before waiting for the camera module, including when
// the module can't load. A second QR in this tab must end the first pairing.
export function PhoneRoute() {
  const [fragment, setFragment] = useState(readCode);
  const clear = useCallback(() => setFragment(''), []);
  const [revision, setRevision] = useState(0);
  useLayoutEffect(() => {
    history.replaceState(null, '', '/scanner');
    function replace(event: Event) {
      const next = event.type === 'hashchange' ? readCode() : '';
      if (location.hash) history.replaceState(null, '', '/scanner');
      flushSync(() => {
        setRevision((n) => n + 1);
        setFragment(next);
      });
    }
    window.addEventListener('pagehide', replace);
    window.addEventListener('hashchange', replace);
    return () => {
      window.removeEventListener('pagehide', replace);
      window.removeEventListener('hashchange', replace);
    };
  }, []);
  useLayoutEffect(() => {
    if (!fragment) return;
    const timer = setTimeout(() => setFragment(''), 120000);
    return () => clearTimeout(timer);
  }, [fragment]);

  return (
    <Suspense fallback="Opening phone scanner…">
      <Phone key={revision} fragment={fragment} clear={clear} />
    </Suspense>
  );
}
