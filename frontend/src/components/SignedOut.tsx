import {Banner} from '@astryxdesign/core/Banner';
import {Card} from '@astryxdesign/core/Card';
import {Code} from '@astryxdesign/core/Code';
import {VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';

/**
 * Off the tailnet, for a browser that is not signed in: how to get a sign-in
 * link, from `castle serve` in a terminal or from the background service.
 */
export function SignedOut({error}: {error: string | null}) {
  return (
    <Card width="100%" maxWidth={480} padding={6}>
      <VStack gap={4}>
        <Heading level={1}>Not signed in</Heading>
        {error != null && <Banner status="error" title="Could not sign in" description={error} />}
        <Text color="secondary">
          Open the link that <Code size="inherit">castle serve</Code> printed when it started; it
          signs this browser in until the server stops. If castle runs as a service, run{' '}
          <Code size="inherit">castle service open</Code> instead: it opens castle, signed in, in
          your default browser.
        </Text>
      </VStack>
    </Card>
  );
}
