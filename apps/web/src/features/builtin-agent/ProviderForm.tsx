import type * as DTO from '../../lib/api/generated';
import { BrandMark, ChoiceGrid, FormField, Icon, Spinner } from '../../design';
import { useLanguage, useT } from '../../lib/i18n';
import { providers } from './providers';
import type { ProviderFormState } from './formState';
import { ProviderFields } from './ProviderFormFields';
import css from './BuiltinSignIn.module.css';

export function ProviderForm({
  form,
  editing,
  hasChatgpt,
  waiting,
  reason,
  canSubmit,
  onChoice,
  onPatch,
  onSubmit,
}: {
  form: ProviderFormState;
  editing: DTO.HarnessAccount | null;
  hasChatgpt: boolean;
  waiting: boolean;
  reason: string | null;
  canSubmit: boolean;
  onChoice: (choice: string) => void;
  onPatch: (patch: Partial<ProviderFormState>) => void;
  onSubmit: () => void;
}) {
  const t = useT();
  const language = useLanguage();
  const preset = providers.find((p) => p.id === form.choice);
  const browser = form.choice === 'chatgpt';

  return (
    <div className={css.form}>
      {!editing && (
        <ChoiceGrid
          value={form.choice}
          onChange={onChoice}
          options={[
            {
              value: 'chatgpt',
              label: t('builtinAgent.chatgpt'),
              leading: <BrandMark brand="openai" size={15} />,
              disabled: hasChatgpt,
              checked: hasChatgpt,
            },
            ...providers.map((p) => ({
              value: p.id,
              label: p.name[language],
              leading: <BrandMark brand={p.mark} size={15} />,
            })),
            {
              value: 'custom',
              label: t('builtinAgent.other'),
              leading: <Icon name="more" size={15} />,
            },
          ]}
        />
      )}
      {browser ? (
        <>
          {editing?.label && (
            <FormField label={t('builtinAgent.account')}>
              <div className={css.line}>
                <BrandMark brand="openai" size={16} />
                <span>{editing.label}</span>
              </div>
            </FormField>
          )}
          {(waiting || reason) && (
            <FormField label="" error={reason}>
              {waiting && (
                <div className={css.line}>
                  <Spinner />
                  <span>{t('builtinAgent.waiting')}</span>
                </div>
              )}
            </FormField>
          )}
        </>
      ) : (
        <ProviderFields
          form={form}
          preset={preset}
          editing={editing !== null}
          reason={reason}
          canSubmit={canSubmit}
          onPatch={onPatch}
          onSubmit={onSubmit}
        />
      )}
    </div>
  );
}
