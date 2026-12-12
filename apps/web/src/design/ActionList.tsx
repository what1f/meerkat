import type { ReactNode } from 'react';
import { StatusDot } from './StatusDot';
import type { Status, UIProps } from './types';
import css from './ActionList.module.css';

export type ActionListProps = Omit<UIProps, 'className' | 'style'> & {
  children: ReactNode;
};

export function ActionList({ children, ...rest }: ActionListProps) {
  return (
    <div {...rest} className={css.root}>
      {children}
    </div>
  );
}

export type ActionListRowProps = Omit<UIProps, 'className' | 'style'> & {
  leading?: ReactNode;
  title: string;
  subtitle?: string;
  status?: Status;
  statusTip?: string;
  actions?: ReactNode;
  active?: boolean;
  onClick?: () => void;
};

ActionList.Row = function Row({
  leading,
  title,
  subtitle,
  status,
  statusTip,
  actions,
  active,
  onClick,
  ...rest
}: ActionListRowProps) {
  return (
    <div {...rest} className={css.row} data-active={active || undefined}>
      <button type="button" className={css.main} onClick={onClick}>
        {leading && <span className={css.leading}>{leading}</span>}
        <span className={css.text}>
          <span className={css.title}>{title}</span>
          {subtitle && <span className={css.subtitle}>{subtitle}</span>}
        </span>
      </button>
      <div className={css.tail}>
        {actions && <div className={css.actions}>{actions}</div>}
        {status && <StatusDot status={status} tip={statusTip} />}
      </div>
    </div>
  );
};
