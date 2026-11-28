import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import type {ApiError} from '../api';

export function LoadError({error, onRetry}: {error: ApiError; onRetry: () => void}) {
  const isBusy = error.status === 503;
  return (
    <Banner
      status={isBusy ? 'warning' : 'error'}
      title={isBusy ? 'The store is busy' : 'Could not load this page'}
      description={error.message}
      endContent={<Button label="Retry" size="sm" onClick={onRetry} />}
    />
  );
}
