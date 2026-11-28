import {Icon} from '@astryxdesign/core/Icon';
import {Archive, File, FileText, Film, Image, Music, NotebookText} from 'lucide-react';
import type {Kind} from '../api';

const ICONS = {
  image: Image,
  video: Film,
  audio: Music,
  document: NotebookText,
  text: FileText,
  archive: Archive,
  other: File,
} satisfies Record<Kind, unknown>;

export function KindIcon({kind, size = 'md'}: {kind: Kind; size?: 'sm' | 'md' | 'lg'}) {
  return <Icon icon={ICONS[kind] ?? File} size={size} color="secondary" />;
}
