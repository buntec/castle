import {expect, test} from 'bun:test';
import {aboutTooltip, missingTools, plain, serviceLog, serviceState, versionLabel} from './about';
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
  config: {path: '/c.toml', exists: false},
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
