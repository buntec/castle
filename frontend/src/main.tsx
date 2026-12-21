import {lazy, Suspense, StrictMode, useCallback, useEffect, useState} from 'react';
import {createRoot} from 'react-dom/client';
import {Theme} from '@astryxdesign/core/theme';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import {themes, defaultThemeSlug} from './astryx-themes';
import {App} from './App';
import {readStored, writeStored} from './storage';
import {THEME_KEY, configuredTheme, themeChoice} from './theme';
import type {ThemeChoice} from './theme';

const Phone = lazy(() => import('./scan/Phone'));

function Root() {
  // The same choice public/theme-init.js applied before the first paint.
  const [theme, setTheme] = useState<ThemeChoice>(() =>
    themeChoice(readStored(THEME_KEY), configuredTheme()),
  );
  const changeTheme = useCallback((choice: ThemeChoice) => {
    setTheme(choice);
    writeStored(THEME_KEY, choice);
  }, []);
  // A choice made in another tab applies here too, as does clearing the
  // site's storage there (an event with no key).
  useEffect(() => {
    // Read back through readStored: storage may be refused, and an event
    // from sessionStorage leaves the stored choice as it is.
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_KEY || e.key === null) {
        setTheme(themeChoice(readStored(THEME_KEY), configuredTheme()));
      }
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);
  return (
    <Theme theme={themes[defaultThemeSlug]} mode={theme}>
      {location.pathname === '/scanner' ? (
        <Suspense fallback="Opening phone scanner…">
          <Phone />
        </Suspense>
      ) : (
        <App theme={theme} onThemeChange={changeTheme} />
      )}
    </Theme>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
