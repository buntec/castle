import {StrictMode, useCallback, useEffect, useState} from 'react';
import {createRoot} from 'react-dom/client';
import {Theme} from '@astryxdesign/core/theme';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import {themes, defaultThemeSlug} from './astryx-themes';
import {App} from './App';
import {readStored, writeStored} from './storage';
import {THEME_KEY, configuredTheme, themeChoice} from './theme';
import type {ThemeChoice} from './theme';

function Root() {
  // The same choice public/theme-init.js applied before the first paint.
  const [theme, setTheme] = useState<ThemeChoice>(() =>
    themeChoice(readStored(THEME_KEY), configuredTheme()),
  );
  const changeTheme = useCallback((choice: ThemeChoice) => {
    setTheme(choice);
    writeStored(THEME_KEY, choice);
  }, []);
  // A choice made in another tab applies here too.
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_KEY) setTheme(themeChoice(e.newValue, configuredTheme()));
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);
  return (
    <Theme theme={themes[defaultThemeSlug]} mode={theme}>
      <App theme={theme} onThemeChange={changeTheme} />
    </Theme>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
