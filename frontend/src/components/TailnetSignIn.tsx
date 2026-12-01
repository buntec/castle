import {useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {pair} from '../api';
import {groupCode} from '../tailnet';

/**
 * On the tailnet, for a browser that is not signed in: enter a one-time code
 * from a device that is (its Connect button), or confirm the one a scanned
 * QR code filled in. Only pressing Sign in uses the code up.
 */
export function TailnetSignIn({
  initialCode,
  onSignedIn,
}: {
  initialCode: string | null;
  onSignedIn: () => void;
}) {
  const [code, setCode] = useState(() => (initialCode == null ? '' : groupCode(initialCode)));
  const [error, setError] = useState<string | null>(null);
  const [isSigningIn, setIsSigningIn] = useState(false);

  const signIn = () => {
    if (code.trim() === '') return;
    setIsSigningIn(true);
    setError(null);
    pair(code)
      .then(onSignedIn)
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setIsSigningIn(false));
  };

  return (
    <Card width="100%" maxWidth={420} padding={6}>
      <form
        onSubmit={e => {
          e.preventDefault();
          signIn();
        }}
      >
        <VStack gap={4}>
          <Heading level={1}>Sign in to castle</Heading>
          <Text color="secondary">
            On a device that is signed in, choose Connect a device in the header, then scan its QR
            code or enter its code here. A code works once, for two minutes; this browser then
            stays signed in.
          </Text>
          <TextInput
            label="Code"
            value={code}
            onChange={setCode}
            placeholder="ABCDE-FGHJK"
            autoComplete="one-time-code"
            status={error == null ? undefined : {type: 'error'}}
          />
          {error != null && <Banner status="error" title="Could not sign in" description={error} />}
          <Button
            label="Sign in"
            type="submit"
            variant="primary"
            isDisabled={code.trim() === ''}
            isLoading={isSigningIn}
          />
        </VStack>
      </form>
    </Card>
  );
}
