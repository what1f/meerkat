import type { ReactNode } from 'react';
import { Icon } from './Icon';
import type { UIProps } from './types';
import css from './ChoiceGrid.module.css';

export type ChoiceGridOption<T extends string> = {
  value: T;
  label: string;
  leading?: ReactNode;
  disabled?: boolean;
  checked?: boolean;
};

export type ChoiceGridProps<T extends string> = Omit<UIProps, 'className' | 'style'> & {
  options: ChoiceGridOption<T>[];
  value: T;
  onChange: (value: T) => void;
};

export function ChoiceGrid<T extends string>({
  options,
  value,
  onChange,
  ...rest
}: ChoiceGridProps<T>) {
  return (
    <div {...rest} className={css.root} role="radiogroup">
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          className={css.item}
          aria-checked={option.value === value}
          disabled={option.disabled}
          onClick={() => onChange(option.value)}
        >
          {option.leading}
          <span className={css.label}>{option.label}</span>
          {option.checked && (
            <span className={css.check}>
              <Icon name="check" size={12} />
            </span>
          )}
        </button>
      ))}
    </div>
  );
}
