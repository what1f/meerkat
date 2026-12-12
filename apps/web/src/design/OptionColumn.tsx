import type { ReactNode } from 'react';
import { Scroller } from './Scroller';
import type { UIProps } from './types';

import css from './OptionColumn.module.css';
export type OptionColumnProps = Omit<UIProps, 'className' | 'style'> & {
  title: string;
  /** Optional controls placed at the right end of the column header. */
  action?: ReactNode;
  /** The options. */
  children?: ReactNode;
  /** Shown in place of options when the column has none. */
  empty?: ReactNode;
  /** A control that is not an option, such as a `Lever`. It sits below the listbox. */
  control?: ReactNode;
};
export function OptionColumn({
  title,
  action,
  children,
  empty,
  control,
  ...rest
}: OptionColumnProps) {
  return (
    <section {...rest} className={css.root} aria-label={title}>
      <div className={css.head}>
        <h3>{title}</h3>
        {action && <div className={css['head-action']}>{action}</div>}
      </div>
      {empty ? (
        <div className={css.empty}>{empty}</div>
      ) : (
        children && <Scroller label={title}>{children}</Scroller>
      )}
      {control && <div className={css.control}>{control}</div>}
    </section>
  );
}
export type OptionColumnGroupProps = Omit<UIProps, 'className' | 'style'> & {
  leading?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
};
OptionColumn.Group = function Group({
  leading,
  action,
  children,
  ...rest
}: OptionColumnGroupProps) {
  return (
    <div {...rest} className={css.group}>
      <span className={css['group-name']}>
        {leading}
        <span>{children}</span>
      </span>
      {action && <span className={css['group-action']}>{action}</span>}
    </div>
  );
};
export type OptionColumnItemProps = Omit<UIProps, 'className' | 'style'> & {
  selected?: boolean;
  dimmed?: boolean;
  mono?: boolean;
  leading?: ReactNode;
  /** Tells apart options that share a label, such as where a model comes from. */
  hint?: string;
  onSelect: () => void;
  children: ReactNode;
};
OptionColumn.Item = function Item({
  selected = false,
  dimmed,
  mono,
  leading,
  hint,
  onSelect,
  children,
  ...rest
}: OptionColumnItemProps) {
  return (
    <button
      {...rest}
      className={css.item}
      type="button"
      role="option"
      aria-selected={selected}
      data-dimmed={dimmed}
      data-mono={mono}
      onClick={onSelect}
      onKeyDown={(e) => {
        const items = Array.from(
          e.currentTarget
            .closest('[role="listbox"]')
            ?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? [],
        );
        const index = items.indexOf(e.currentTarget);
        const next =
          e.key === 'ArrowDown'
            ? (index + 1) % items.length
            : e.key === 'ArrowUp'
              ? (index + items.length - 1) % items.length
              : e.key === 'Home'
                ? 0
                : e.key === 'End'
                  ? items.length - 1
                  : undefined;
        if (next !== undefined) {
          e.preventDefault();
          items[next]?.focus();
        }
      }}
    >
      {leading}
      <span data-label>{children}</span>
      {hint && <span data-hint>{hint}</span>}
    </button>
  );
};
