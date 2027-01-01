import {useCallback, useEffect, useState} from 'react';
import {AppShell} from '@astryxdesign/core/AppShell';
import {HStack} from '@astryxdesign/core/Layout';
import {Center} from '@astryxdesign/core/Center';
import {useAnnounce} from '@astryxdesign/core/hooks';
import {Spinner} from '@astryxdesign/core/Spinner';
import {TopNav, TopNavHeading, TopNavItem} from '@astryxdesign/core/TopNav';
import {DEFAULT_SORT, NO_FILTERS, SORT_KEYS, signIn} from './api';
import type {Filters, Sort} from './api';
import {IngestProvider} from './ingest';
import {OcrProvider} from './ocr';
import {DupsPage} from './pages/DupsPage';
import {SearchPage} from './pages/SearchPage';
import type {ResultView} from './pages/SearchPage';
import {StatsPage} from './pages/StatsPage';
import {AboutButton} from './components/About';
import {AddFilesButton, AddFilesDialog} from './components/AddFiles';
import {ConnectDevice} from './components/ConnectDevice';
import {ScanButton, ScanDialog} from './components/ScanButton';
import {SignedOut} from './components/SignedOut';
import {TailnetSignIn} from './components/TailnetSignIn';
import {ThemeToggle} from './components/ThemeToggle';
import {access, codeFromUrl} from './tailnet';
import {readStored, writeStored} from './storage';
import type {ThemeChoice} from './theme';

type Page = 'search' | 'stats' | 'dups';

const VIEW_KEY = 'castle-view';
const SORT_KEY = 'castle-sort';
/** `on` or `off`; anything else is off: the list without thumbnails. */
const THUMBNAILS_KEY = 'castle-thumbnails';
/** `on` or `off`; anything else is on: the timeline above the results. */
const TIMELINE_KEY = 'castle-timeline';

/** Stored as `name` or `name-desc`; anything else is the default. */
function readSort(): Sort {
  const [key, order] = (readStored(SORT_KEY) ?? '').split('-');
  const known = SORT_KEYS.find(k => k.value === key);
  return known == null
    ? DEFAULT_SORT
    : {key: known.value, isDescending: order === 'desc'};
}

// Only keep navigation fragments in state. Sign-in links carry secrets.
function routeHash(): string {
  const hash = window.location.hash;
  return hash.startsWith('#/') ? hash : '#/';
}

function pageOf(hash: string): Page {
  if (hash.startsWith('#/stats')) return 'stats';
  if (hash.startsWith('#/dups')) return 'dups';
  return 'search';
}

function go(page: Page) {
  window.location.hash = page === 'search' ? '#/' : `#/${page}`;
}

type Session = 'signing-in' | 'ready' | 'signed-out' | {error: string};

/** The link castle serve prints carries a token in its fragment: `#token=…`. */
function tokenFromUrl(): string | null {
  const match = /^#token=([0-9A-Za-z_-]+)$/.exec(window.location.hash);
  return match ? match[1] : null;
}

/** Served on the tailnet (`castle serve --tailscale`), or on 127.0.0.1. */
const ACCESS = access();

export function App({
  theme,
  onThemeChange,
}: {
  theme: ThemeChoice;
  onThemeChange: (choice: ThemeChoice) => void;
}) {
  // A pairing link (a scanned QR code) carries a code to confirm.
  const [pairCode, setPairCode] = useState(() =>
    ACCESS === 'tailnet' ? codeFromUrl(window.location.pathname, window.location.hash) : null,
  );
  // The startup token signs in on 127.0.0.1 only: on the tailnet, a link
  // with one is a page to sign in to with a code.
  const [session, setSession] = useState<Session>(() =>
    pairCode != null
      ? 'signed-out'
      : tokenFromUrl() == null
        ? 'ready'
        : ACCESS === 'tailnet'
          ? 'signed-out'
          : 'signing-in',
  );
  const [hash, setHash] = useState(routeHash);
  const page = pageOf(hash);
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [selected, setSelected] = useState<string | null>(null);
  const [view, setView] = useState<ResultView>(() => {
    const stored = readStored(VIEW_KEY);
    return stored === 'grid' || stored === 'map' || stored === 'folders' ? stored : 'list';
  });
  const changeView = useCallback((v: ResultView) => {
    setView(v);
    writeStored(VIEW_KEY, v);
  }, []);
  const [hasThumbnails, setHasThumbnails] = useState(() => readStored(THUMBNAILS_KEY) === 'on');
  const changeThumbnails = useCallback((on: boolean) => {
    setHasThumbnails(on);
    writeStored(THUMBNAILS_KEY, on ? 'on' : 'off');
  }, []);
  const [hasTimeline, setHasTimeline] = useState(() => readStored(TIMELINE_KEY) !== 'off');
  const changeTimeline = useCallback((on: boolean) => {
    setHasTimeline(on);
    writeStored(TIMELINE_KEY, on ? 'on' : 'off');
  }, []);
  const [sort, setSort] = useState<Sort>(readSort);
  const changeSort = useCallback((s: Sort) => {
    setSort(s);
    writeStored(SORT_KEY, s.isDescending ? `${s.key}-desc` : s.key);
  }, []);

  useEffect(() => {
    // The code is in the sign-in form now: drop it from the address bar.
    if (pairCode != null) window.history.replaceState(null, '', '/pair');
    else if (ACCESS === 'tailnet' && tokenFromUrl() != null)
      window.history.replaceState(null, '', '/#/');
    // Once, as the page loads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const onPaired = useCallback(() => {
    // Used up: a later sign-out must not offer it again.
    setPairCode(null);
    window.history.replaceState(null, '', '/#/');
    setHash('#/');
    setSession('ready');
  }, []);

  const announce = useAnnounce();

  useEffect(() => {
    if (ACCESS === 'tailnet') return;
    const token = tokenFromUrl();
    if (token == null) return;
    // Drop the token from the address bar and history right away.
    window.history.replaceState(null, '', '#/');
    signIn(token)
      .then(() => setSession('ready'))
      .catch((e: unknown) => {
        const error = e instanceof Error ? e.message : String(e);
        setSession({error});
        // The banner is only seen: say why signing in ended, too.
        announce(`Could not sign in: ${error}`, 'assertive');
      });
  }, [announce]);

  useEffect(() => {
    const onHash = () => {
      setHash(routeHash());
      setSelected(null);
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  // The responsive header remounts its buttons across breakpoints. Keep the
  // scanner outside the shell so rotating a phone preserves pages and video.
  const [scanning, setScanning] = useState(false);
  const [paired, setPaired] = useState(false);
  const onSignedOut = useCallback(() => setSession('signed-out'), []);
  // Any page behind the scanner can notice that the session ended. Keep the
  // scan, so the user can sign in elsewhere and save it.
  const shown = scanning ? 'ready' : session;
  const [visit, setVisit] = useState(0);
  const closeScan = () => {
    setScanning(false);
    if (session !== 'signed-out') return;
    // The user may have signed in elsewhere. Load the page afresh to find out.
    setSession('ready');
    setVisit((n) => n + 1);
  };
  const showSearch = useCallback((f: Partial<Filters>) => {
    setFilters({...NO_FILTERS, ...f});
    go('search');
  }, []);
  const onShowKind = useCallback((kind: Filters['kind']) => showSearch({kind}), [showSearch]);
  const onShowMime = useCallback((mime: string) => showSearch({mime}), [showSearch]);
  const onShowWithoutText = useCallback(
    () => showSearch({kind: 'document', noText: true}),
    [showSearch],
  );

  const nav = (
    <TopNav
      label="Main"
      heading={<TopNavHeading heading="castle" headingHref="#/" />}
      startContent={
        <>
          <TopNavItem label="Search" href="#/" isSelected={page === 'search'} />
          <TopNavItem label="Statistics" href="#/stats" isSelected={page === 'stats'} />
          <TopNavItem label="Duplicates" href="#/dups" isSelected={page === 'dups'} />
        </>
      }
      endContent={
        <HStack gap={2} vAlign="center">
          {shown === 'ready' && <AddFilesButton />}
          {shown === 'ready' && <ScanButton paired={paired} onOpen={() => setScanning(true)} />}
          {shown === 'ready' && <ConnectDevice onSignedOut={onSignedOut} />}
          {shown === 'ready' && <AboutButton onSignedOut={onSignedOut} />}
          <ThemeToggle value={theme} onChange={onThemeChange} />
        </HStack>
      }
    />
  );

  let body;
  if (shown === 'signing-in') {
    body = (
      <Center>
        <Spinner size="lg" label="Signing in" />
      </Center>
    );
  } else if (ACCESS === 'tailnet' && shown !== 'ready') {
    body = (
      <Center>
        <TailnetSignIn initialCode={pairCode} onSignedIn={onPaired} />
      </Center>
    );
  } else if (shown === 'signed-out' || typeof shown === 'object') {
    body = (
      <Center>
        <SignedOut error={typeof shown === 'object' ? shown.error : null} />
      </Center>
    );
  } else if (page === 'stats') {
    body = (
      <StatsPage
        onSignedOut={onSignedOut}
        onShowKind={onShowKind}
        onShowMime={onShowMime}
        onShowWithoutText={onShowWithoutText}
      />
    );
  } else if (page === 'dups') {
    body = <DupsPage hash={hash} selected={selected} onSelect={setSelected} onSignedOut={onSignedOut} />;
  } else {
    body = (
      <SearchPage
        filters={filters}
        onFiltersChange={setFilters}
        selected={selected}
        onSelect={setSelected}
        view={view}
        onViewChange={changeView}
        hasThumbnails={hasThumbnails}
        onThumbnailsChange={changeThumbnails}
        hasTimeline={hasTimeline}
        onTimelineChange={changeTimeline}
        sort={sort}
        onSortChange={changeSort}
        onSignedOut={onSignedOut}
      />
    );
  }

  if (shown !== 'ready') return <AppShell topNav={nav}>{body}</AppShell>;
  // Around the header too: its Add files button follows the upload.
  return (
    <OcrProvider onSignedOut={onSignedOut}>
      <IngestProvider onSignedOut={onSignedOut}>
        <AppShell key={visit} topNav={nav}>
          {body}
          <AddFilesDialog onSignedOut={onSignedOut} />
        </AppShell>
        {/* Also holds a paired phone between scans. Signing out unmounts it. */}
        <ScanDialog isOpen={scanning} onClose={closeScan} onPaired={setPaired} />
      </IngestProvider>
    </OcrProvider>
  );
}
