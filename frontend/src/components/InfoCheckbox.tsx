import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import type {CheckboxInputProps} from '@astryxdesign/core/CheckboxInput';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack} from '@astryxdesign/core/Layout';

/**
 * A checkbox with an info tip after its label. CheckboxInput has no
 * `labelTooltip` as text inputs do, only a visible `description`; explanations
 * go in the tip instead (frontend/AGENTS.md).
 *
 * Props that would misplace the tip are left out: `status` (a message below
 * moves it off the label line), `width` and other sizing (`xstyle`,
 * `className`, `style`: they put it at the far edge) and `isLabelHidden`
 * (leaves it next to no label).
 */
type Props = Omit<
  CheckboxInputProps,
  'description' | 'status' | 'width' | 'xstyle' | 'className' | 'style' | 'isLabelHidden'
> & {
  info: string;
};

export function InfoCheckbox({info, ...props}: Props) {
  return (
    <HStack gap={1} vAlign="center">
      <CheckboxInput {...props} />
      <InfoTip content={info} label={`About ${props.label}`} />
    </HStack>
  );
}
