import { useState } from 'react';
import { Icon } from './Icon';
import type { UIProps } from './types';
import css from './TagInput.module.css';

export type TagInputProps = Omit<UIProps, 'className' | 'style'> & {
  values: string[];
  onChange: (values: string[]) => void;
  placeholder?: string;
  removeLabel: string;
  'aria-label'?: string;
};

export function TagInput({
  values,
  onChange,
  placeholder,
  removeLabel,
  'aria-label': ariaLabel,
  ...rest
}: TagInputProps) {
  const [draft, setDraft] = useState('');
  const commit = (raw: string) => {
    const next = raw.trim();
    if (!next) return;
    if (!values.includes(next)) onChange([...values, next]);
    setDraft('');
  };
  return (
    <div {...rest} className={css.root}>
      {values.map((item) => (
        <span key={item} className={css.tag}>
          <span>{item}</span>
          <button
            type="button"
            className={css.remove}
            aria-label={`${removeLabel} ${item}`}
            onClick={() => onChange(values.filter((value) => value !== item))}
          >
            <Icon name="x" size={10} />
          </button>
        </span>
      ))}
      <input
        className={css.input}
        value={draft}
        placeholder={placeholder}
        aria-label={ariaLabel}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => commit(draft)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
            e.preventDefault();
            commit(draft);
          } else if (e.key === 'Backspace' && draft === '' && values.length > 0) {
            onChange(values.slice(0, -1));
          }
        }}
      />
    </div>
  );
}
