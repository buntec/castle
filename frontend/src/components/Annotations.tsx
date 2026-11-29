import {useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import {ApiError, correct, setTags, SignedOut} from '../api';
import type {Blob, CorrectionChange} from '../api';
import {takenAt} from '../format';
import {tagItem, tagSource} from '../tagSource';

type Props = {
  blob: Blob;
  /** The blob as the server has it after a change. */
  onBlobChange: (blob: Blob) => void;
  onSignedOut: () => void;
};

function messageOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 503) {
    return 'The store is busy with another castle command. Try again when it has finished.';
  }
  return e instanceof Error ? e.message : String(e);
}

/**
 * The blob's tags: add one by typing it, remove one with its ×. Saves the
 * whole selection, since the editor may report several changes at once (its
 * bottom sheet on a phone saves them together).
 */
export function TagEditor({blob, onBlobChange, onSignedOut}: Props) {
  const [error, setError] = useState<string | null>(null);
  const [isSaving, setIsSaving] = useState(false);

  return (
    <Tokenizer
      label="Tags"
      isLabelHidden
      placeholder={blob.tags.length === 0 ? 'Add a tag' : 'Add another'}
      searchSource={tagSource}
      value={blob.tags.map(t => tagItem(t))}
      hasCreate
      hasEntriesOnFocus
      emptySearchText="Type a new tag and press Enter"
      isDisabled={isSaving}
      status={error == null ? undefined : {type: 'error', message: error}}
      width="100%"
      onChange={(items, change) => {
        if (change.type === 'reorder') return;
        setIsSaving(true);
        setError(null);
        setTags(blob.hash, items.map(i => i.label))
          .then(onBlobChange)
          .catch((e: unknown) => {
            if (e instanceof SignedOut) onSignedOut();
            else setError(messageOf(e));
          })
          .finally(() => setIsSaving(false));
      }}
    />
  );
}

/** What a capture time looks like in the form: as typed, `2019-06-14 12:30:00`. */
function takenInput(b: Blob): string {
  return b.taken_at == null ? '' : takenAt(b.taken_at);
}

function locationInput(b: Blob): string {
  return b.lat == null || b.lon == null ? '' : `${b.lat.toFixed(6)},${b.lon.toFixed(6)}`;
}

type CorrectionProps = Props & {
  /** Closes the form. */
  onDone: () => void;
};

/**
 * Set the capture time or location by hand. A cleared field undoes its
 * correction, bringing back what the file says.
 */
export function CorrectionForm({blob, onBlobChange, onSignedOut, onDone}: CorrectionProps) {
  const [taken, setTaken] = useState(() => takenInput(blob));
  const [location, setLocation] = useState(() => locationInput(blob));
  const [error, setError] = useState<string | null>(null);
  const [isSaving, setIsSaving] = useState(false);

  const isTakenCorrected = blob.taken_source === 'corrected';
  const change: CorrectionChange = {};
  if (taken.trim() !== takenInput(blob)) {
    change.taken_at = taken.trim() === '' ? (isTakenCorrected ? null : undefined) : taken;
  }
  if (location.trim() !== locationInput(blob)) {
    change.location =
      location.trim() === '' ? (blob.location_corrected ? null : undefined) : location;
  }
  const hasChange = change.taken_at !== undefined || change.location !== undefined;

  const save = () => {
    setIsSaving(true);
    setError(null);
    correct(blob.hash, change)
      .then(reply => {
        onBlobChange(reply);
        onDone();
      })
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else setError(messageOf(e));
      })
      .finally(() => setIsSaving(false));
  };

  return (
    <VStack gap={3}>
      <TextInput
        label="Taken"
        size="sm"
        description="2019-06-14 12:30, 2019-06-14, 2019-06 or 2019. Local time."
        placeholder={isTakenCorrected ? 'Empty: as the file says' : 'Unknown'}
        value={taken}
        onChange={setTaken}
        onEnter={hasChange ? save : undefined}
        hasClear
      />
      <TextInput
        label="Location"
        size="sm"
        description="A city or town (Lisbon, or Paris, Texas) or latitude,longitude."
        placeholder={blob.location_corrected ? 'Empty: as the file says' : 'Unknown'}
        value={location}
        onChange={setLocation}
        onEnter={hasChange ? save : undefined}
        hasClear
      />
      {(isTakenCorrected || blob.location_corrected) && (
        <Text type="supporting" color="secondary">
          Clear a field to go back to what the file itself says.
        </Text>
      )}
      {error != null && <Banner status="error" title="Not saved" description={error} />}
      <HStack gap={2}>
        <Button
          label="Save"
          size="sm"
          variant="primary"
          isDisabled={!hasChange}
          isLoading={isSaving}
          onClick={save}
        />
        <Button label="Cancel" size="sm" variant="ghost" onClick={onDone} />
      </HStack>
    </VStack>
  );
}
