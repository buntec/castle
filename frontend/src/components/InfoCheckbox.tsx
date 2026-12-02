import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import type {CheckboxInputProps} from '@astryxdesign/core/CheckboxInput';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack} from '@astryxdesign/core/Layout';

/**
 * A checkbox with an info tip after its label. CheckboxInput has no
 * `labelTooltip` as text inputs do, only a visible `description`; explanations
 * go in the tip instead (frontend/AGENTS.md).
 */
export function InfoCheckbox({info, ...props}: Omit<CheckboxInputProps, 'description'> & {info: string}) {
  return (
    <HStack gap={1} vAlign="center">
      <CheckboxInput {...props} />
      <InfoTip content={info} label={`About ${props.label}`} />
    </HStack>
  );
}
