import {Icon} from '@astryxdesign/core/Icon';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Tooltip} from '@astryxdesign/core/Tooltip';
import {Monitor, Moon, Sun} from 'lucide-react';
import {parseTheme} from '../theme';
import type {ThemeChoice} from '../theme';

const HINT: Record<ThemeChoice, string> = {
  light: 'Theme: light',
  dark: 'Theme: dark',
  system: 'Theme: as the system is set',
};

const CHOICES = 'Light, dark, or as the system is set';

/** Light / Dark / System, in the header. Arrow keys move between them. */
export function ThemeToggle({
  value,
  onChange,
}: {
  value: ThemeChoice;
  onChange: (choice: ThemeChoice) => void;
}) {
  return (
    <Tooltip content={`${HINT[value]}. ${CHOICES}.`} placement="below"
      alignment="end"
      hasHoverIndication={false}
      // The trigger is a wrapper: focus on a segment inside it counts only
      // with "always". A tap picks a theme; it should not also pin a tooltip.
      focusTrigger="always"
      touchTrigger="none"
    >
      <SegmentedControl
        label="Theme"
        size="sm"
        value={value}
        onChange={v => {
          const choice = parseTheme(v);
          if (choice != null) onChange(choice);
        }}
      >
        <SegmentedControlItem value="light" label="Light" isLabelHidden icon={<Icon icon={Sun} size="sm" />} />
        <SegmentedControlItem value="dark" label="Dark" isLabelHidden icon={<Icon icon={Moon} size="sm" />} />
        <SegmentedControlItem
          value="system"
          label="System"
          isLabelHidden
          icon={<Icon icon={Monitor} size="sm" />}
        />
      </SegmentedControl>
    </Tooltip>
  );
}
