import {expect, test} from 'bun:test';
import {
  aboutTooltip,
  configNote,
  missingTools,
  ocrLanguagesText,
  plain,
  serviceLog,
  serviceState,
  toolSource,
  versionLabel,
} from './about';
import type {Info, ToolInfo} from './api';

const tool = (name: string, found: boolean): ToolInfo => ({
  name,
  found,
  path: found ? `/usr/bin/${name}` : null,
  from: found ? 'PATH' : null,
  package: name,
  without: 'text',
});

const info = (over: Partial<Info> = {}): Info => ({
  version: '1.2.3',
  commit: null,
  store: '/s',
  store_exists: true,
  index: '/s/index.sqlite',
  config: {path: '/c.toml', exists: false, loaded: false},
  service: {installed: null, log_file: null, log_command: null},
  tools: [tool('pdftotext', true), tool('djvutxt', false), tool('restic', false)],
  ocr_languages: null,
  ...over,
});

test('missing tools are the ones not found; none before info has loaded', () => {
  expect(missingTools(info()).map(t => t.name)).toEqual(['djvutxt', 'restic']);
  expect(missingTools(null)).toEqual([]);
});

test('the tooltip names what is missing', () => {
  expect(aboutTooltip(info())).toBe('2 optional tools missing: djvutxt, restic');
  expect(aboutTooltip(info({tools: [tool('restic', false)]}))).toBe(
    'Optional tool missing: restic',
  );
  expect(aboutTooltip(info({tools: [tool('restic', true)]}))).toBe(
    'About castle: version, tools, paths',
  );
  expect(aboutTooltip(null)).toBe('About castle: version, tools, paths');
});

test('the version has the commit when there is one', () => {
  expect(versionLabel(info())).toBe('1.2.3');
  expect(versionLabel(info({commit: 'abc123'}))).toBe('1.2.3 (abc123)');
});

test('the service log is a file or a command', () => {
  expect(serviceLog(info())).toBeNull();
  const mac = {installed: true, log_file: '/l/serve.log', log_command: null};
  expect(serviceLog(info({service: mac}))).toBe('/l/serve.log');
  expect(serviceState(info({service: mac}))).toBe('installed');
  const linux = {installed: false, log_file: null, log_command: 'journalctl --user -u x'};
  expect(serviceLog(info({service: linux}))).toBe('journalctl --user -u x');
  expect(serviceState(info({service: linux}))).toBe('not installed');
  expect(serviceState(info())).toBeNull();
});

test('what is lost reads without the terminal\'s backticks', () => {
  expect(plain('perceptual hashes (for `dups --similar`)')).toBe(
    'perceptual hashes (for dups --similar)',
  );
});

test('a tool says where its path came from, and a configured one that is not there says so', () => {
  expect(toolSource(tool('pdftotext', true))).toBe('from PATH');
  const configured = {...tool('bsdtar', true), from: 'config' as const};
  expect(toolSource(configured)).toBe('from the config file');
  expect(toolSource({...configured, found: false})).toBe(
    'from the config file: not an executable file',
  );
});

test('the config file note tells what is there now from what was read at startup', () => {
  const f = (exists: boolean, loaded: boolean) => ({path: '/c.toml', exists, loaded});
  expect(configNote(f(true, true))).toBeNull();
  expect(configNote(f(false, false))).toBe('not found: using defaults');
  expect(configNote(f(true, false))).toBe('created since castle serve started: a restart reads it');
  expect(configNote(f(false, true))).toBe(
    'removed since castle serve started: its settings stay until a restart',
  );
});

test('the OCR languages line: listed, none, unknown, or left out without tesseract', () => {
  const withTesseract = [tool('tesseract', true)];
  expect(ocrLanguagesText(info({tools: withTesseract, ocr_languages: ['deu', 'eng']}))).toEqual({
    text: 'deu, eng',
    isNote: false,
  });
  expect(ocrLanguagesText(info({tools: withTesseract, ocr_languages: []}))).toEqual({
    text: 'none installed',
    isNote: true,
  });
  expect(ocrLanguagesText(info({tools: withTesseract}))).toEqual({
    text: 'unknown: tesseract did not say in time',
    isNote: true,
  });
  expect(ocrLanguagesText(info({tools: [tool('tesseract', false)]}))).toBeNull();
});
