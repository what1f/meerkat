import type { Ref } from 'react';
import type { UIProps } from './types';
import { Icon } from './Icon';
import type { IconName } from './icons';
import css from './IconButton.module.css';
export type IconButtonProps = Omit<UIProps, 'className' | 'style'> & {
  ref?: Ref<HTMLButtonElement>;
  icon: IconName;
  label: string;
  size?: 'xs' | 'sm' | 'md';
  spinning?: boolean;
  alert?: boolean;
  /** Optional only when the button is a Menu or Popover trigger. */
  onClick?: () => void;
};
export function IconButton({
  icon,
  label,
  size = 'md',
  spinning,
  alert,
  onClick,
  ...rest
}: IconButtonProps) {
  return (
    <button
      {...rest}
      className={css.root}
      type="button"
      data-size={size}
      data-spinning={spinning || undefined}
      data-alert={alert || undefined}
      onClick={onClick}
      title={label}
      aria-label={label}
    >
      <Icon name={icon} size={size === 'xs' ? 12 : 16} />
    </button>
  );
}
