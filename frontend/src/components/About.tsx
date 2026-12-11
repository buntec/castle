import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, Layout, LayoutContent, VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {MetadataList, MetadataListItem} from '@astryxdesign/core/MetadataList';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {StatusDot} from '@astryxdesign/core/StatusDot';
import {Table, pixel, proportional} from '@astryxdesign/core/Table';
import type {TableColumn} from '@astryxdesign/core/Table';
import {Heading, Text} from '@astryxdesign/core/Text';
import {Info as InfoIcon, TriangleAlert} from 'lucide-react';
import {info as fetchInfo} from '../api';
import type {Info, ToolInfo} from '../api';
import {
  RELEASES_URL,
  aboutTooltip,
  configNote,
  missingTools,
  plain,
  serviceLog,
  serviceState,
  toolSource,
  versionLabel,
} from '../about';
import {LoadError} from './LoadError';
import {useLoad} from '../useLoad';

/**
 * The header's *About* button: opens what this castle is and how it is set
 * up (`castle info`). Marked when an optional tool is missing.
 */
export function AboutButton({onSignedOut}: {onSignedOut: () => void}) {
  const load = useLoad(fetchInfo, onSignedOut);
  const [isOpen, setIsOpen] = useState(false);
  const isMissing = missingTools(load.data).length > 0;
  return (
    <>
      <Button
        label="About"
        tooltip={aboutTooltip(load.data)}
        icon={<Icon icon={InfoIcon} size="sm" />}
        endContent={
          isMissing ? (
            <Icon icon={TriangleAlert} size="sm" color="warning" label="Optional tools missing" />
          ) : undefined
        }
        variant="ghost"
        size="sm"
        onClick={() => {
          setIsOpen(true);
          // Afresh: the report looks again at what is on disk now.
          load.reload();
        }}
      />
      <Dialog isOpen={isOpen} onOpenChange={setIsOpen} width={880}>
        {isOpen && (
          <Layout
            header={
              <DialogHeader
                title="About castle"
                onOpenChange={() => setIsOpen(false)}
                endContent={
                  <InfoTip
                    label="About this dialog"
                    content="What castle info prints: this castle's version, the optional tools, and the paths it reads and writes, as they are now on disk: each time it opens, it looks again. castle never checks for updates itself."
                  />
                }
              />
            }
            content={
              <LayoutContent padding={4}>
                {load.error != null ? (
                  <LoadError error={load.error} onRetry={load.reload} />
                ) : load.data == null ? (
                  <VStack gap={4}>
                    <Skeleton height={60} />
                    <Skeleton height={240} />
                    <Skeleton height={120} />
                  </VStack>
                ) : (
                  <AboutContent info={load.data} />
                )}
              </LayoutContent>
            }
          />
        )}
      </Dialog>
    </>
  );
}

const toolColumns = [
  {
    key: 'name',
    header: 'Tool',
    width: pixel(110),
    renderCell: (t: ToolInfo) => <Text type="code" size="sm">{t.name}</Text>,
  },
  {
    key: 'found',
    header: 'Status',
    width: pixel(110),
    renderCell: (t: ToolInfo) => (
      <HStack gap={2} vAlign="center">
        <StatusDot
          variant={t.found ? 'success' : 'warning'}
          label={t.found ? 'Found' : 'Missing'}
        />
        <Text>{t.found ? 'found' : 'missing'}</Text>
      </HStack>
    ),
  },
  {
    key: 'path',
    header: 'Path',
    width: proportional(2, {minWidth: 180}),
    renderCell: (t: ToolInfo) =>
      t.path == null ? (
        <Text color="secondary">not found</Text>
      ) : (
        <VStack gap={0}>
          <Text type="code" size="sm">{t.path}</Text>
          <Text type="supporting" color="secondary">
            {toolSource(t)}
          </Text>
        </VStack>
      ),
  },
  {
    key: 'package',
    header: 'Package',
    width: pixel(110),
    renderCell: (t: ToolInfo) => <Text>{t.package}</Text>,
  },
  {
    key: 'without',
    header: 'Lost without it',
    width: proportional(1, {minWidth: 140}),
    renderCell: (t: ToolInfo) => <Text color={t.found ? 'secondary' : 'primary'}>{plain(t.without)}</Text>,
  },
] satisfies TableColumn<ToolInfo>[];

function AboutContent({info}: {info: Info}) {
  const missing = missingTools(info).length;
  const log = serviceLog(info);
  const state = serviceState(info);
  return (
    <VStack gap={6}>
      <VStack gap={3}>
        <Heading level={3}>Version</Heading>
        <MetadataList>
          <MetadataListItem label="castle">
            <Text type="code" size="sm">{versionLabel(info)}</Text>
          </MetadataListItem>
          <MetadataListItem label="Releases">
            <Link href={RELEASES_URL} isExternalLink>
              github.com/buntec/castle/releases
            </Link>
          </MetadataListItem>
        </MetadataList>
      </VStack>

      <VStack gap={3}>
        <HStack gap={2} vAlign="center">
          <Heading level={3}>Tools</Heading>
          <InfoTip
            label="About optional tools"
            content="castle works without them; files that need a missing one are indexed without what it would find. This shows where each is now. Install a missing one, or point [tools] in the config file at it, then restart castle serve so it uses it, and reindex."
          />
        </HStack>
        <Text color="secondary">
          {missing === 0
            ? 'All optional tools found.'
            : `${missing} of ${info.tools.length} optional tools missing.`}
        </Text>
        <Table<ToolInfo>
          data={info.tools}
          columns={toolColumns}
          idKey="name"
          dividers="rows"
          density="compact"
        />
        {info.ocr_languages != null && (
          <MetadataList>
            <MetadataListItem label="OCR languages">
              {info.ocr_languages.length === 0 ? (
                <Text color="secondary">none installed</Text>
              ) : (
                info.ocr_languages.join(', ')
              )}
            </MetadataListItem>
          </MetadataList>
        )}
      </VStack>

      <VStack gap={3}>
        <Heading level={3}>Paths &amp; logs</Heading>
        <MetadataList>
          <MetadataListItem label="Store">
            <Text type="code" size="sm">{info.store}</Text>
          </MetadataListItem>
          <MetadataListItem label="Index">
            <Text type="code" size="sm">{info.index}</Text>
          </MetadataListItem>
          <MetadataListItem label="Config file">
            {info.config == null ? (
              <Text color="secondary">none (HOME is not set)</Text>
            ) : (
              <>
                <Text type="code" size="sm">{info.config.path}</Text>
                {configNote(info.config) != null && (
                  <Text color="secondary"> ({configNote(info.config)})</Text>
                )}
              </>
            )}
          </MetadataListItem>
          {log != null && (
            <MetadataListItem label="Service log">
              <Text type="code" size="sm">{log}</Text>
              {state != null && <Text color="secondary"> (service {state})</Text>}
            </MetadataListItem>
          )}
        </MetadataList>
      </VStack>
    </VStack>
  );
}
