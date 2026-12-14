import {useEffect, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {ApiError, SignedOut, folderZipSummary, folderZipUrl, hasAnyFilter} from '../api';
import type {Filters, ZipSummary} from '../api';
import {count} from '../format';
import {zipSummaryLabel} from '../folderTree';
import type {ZipTarget} from '../folderTree';
import {InfoCheckbox} from './InfoCheckbox';

type Props = {
  /** The folder to download; `null`: the dialog is closed. */
  target: ZipTarget | null;
  /** The filters of the tree shown: the zip holds what it shows. */
  filters: Filters;
  onClose: () => void;
  onSignedOut: () => void;
};

/**
 * "Download as zip" for a folder or device of the Folders view: says how many
 * files the zip holds and their size (with or without earlier versions)
 * before the download starts.
 */
export function ZipDownload({target, filters, onClose, onSignedOut}: Props) {
  return (
    <Dialog
      isOpen={target != null}
      onOpenChange={open => !open && onClose()}
      width={480}
      purpose="form">
      {target != null && (
        <ZipForm target={target} filters={filters} onClose={onClose} onSignedOut={onSignedOut} />
      )}
    </Dialog>
  );
}

type Summary =
  | {status: 'loading'}
  | {status: 'done'; summary: ZipSummary}
  | {status: 'error'; error: ApiError};

function ZipForm({
  target,
  filters,
  onClose,
  onSignedOut,
}: Omit<Props, 'target'> & {target: ZipTarget}) {
  const [hasVersions, setHasVersions] = useState(false);
  const [summary, setSummary] = useState<Summary>({status: 'loading'});

  useEffect(() => {
    const controller = new AbortController();
    setSummary({status: 'loading'});
    folderZipSummary(filters, target.device, target.dir, hasVersions, controller.signal)
      .then(s => {
        // A reply for other settings, already on its way when they changed.
        if (!controller.signal.aborted) setSummary({status: 'done', summary: s});
      })
      .catch((e: unknown) => {
        if (controller.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else
          setSummary({
            status: 'error',
            error: e instanceof ApiError ? e : new ApiError(0, String(e)),
          });
      });
    return () => controller.abort();
  }, [filters, target, hasVersions, onSignedOut]);

  const ready = summary.status === 'done' && summary.summary.files > 0 ? summary.summary : null;
  const download = () => {
    if (ready == null) return;
    // A link with `download`: an error reply fails the download rather
    // than replacing the page.
    const a = document.createElement('a');
    a.href = folderZipUrl(filters, target.device, target.dir, hasVersions);
    a.download = ready.name;
    a.click();
    onClose();
  };

  return (
    <Layout
      header={
        <DialogHeader
          title="Download as zip"
          subtitle={target.title}
          endContent={
            <InfoTip
              label="About the zip"
              content="The zip is made as it downloads: if the download is cut off, it starts over."
            />
          }
          onOpenChange={onClose}
        />
      }
      content={
        <LayoutContent>
          <VStack gap={3}>
            {summary.status === 'loading' && (
              <HStack gap={2} vAlign="center">
                <Spinner size="sm" />
                <Text color="secondary">Counting files…</Text>
              </HStack>
            )}
            {summary.status === 'done' && summary.summary.files > 0 && (
              <Text weight="medium" hasTabularNumbers>
                {summary.summary.name}:{' '}
                {zipSummaryLabel(summary.summary.files, summary.summary.bytes)}
              </Text>
            )}
            {summary.status === 'done' && summary.summary.files === 0 && (
              <Banner
                status="info"
                title="Nothing to download"
                description={
                  summary.summary.skipped > 0
                    ? 'None of the matching paths can be recreated in the zip.'
                    : hasAnyFilter(filters)
                      ? 'No file here matches the search.'
                      : 'No file is here any more.'
                }
              />
            )}
            {summary.status === 'error' && (
              <Banner
                status={summary.error.status === 503 ? 'warning' : 'error'}
                title={summary.error.status === 503 ? 'The store is busy' : 'Cannot download'}
                description={summary.error.message}
              />
            )}
            <InfoCheckbox
              label="Include earlier versions"
              info="As notes-v1.txt, notes-v2.txt, …: oldest first. Current files keep their names."
              value={hasVersions}
              onChange={setHasVersions}
            />
            {hasAnyFilter(filters) && (
              <Text type="supporting" color="secondary">
                Only files that match the search, as the tree shows them.
              </Text>
            )}
            {summary.status === 'done' && summary.summary.skipped > 0 && (
              <Text type="supporting" color="secondary">
                {summary.summary.skipped === 1
                  ? '1 path with no filename or a “.” or “..” part is left out.'
                  : `${count(summary.summary.skipped)} paths with no filename or a “.” or “..” part are left out.`}
              </Text>
            )}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="secondary" onClick={onClose} />
            <Button
              label="Download"
              variant="primary"
              isDisabled={ready == null}
              onClick={download}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}
