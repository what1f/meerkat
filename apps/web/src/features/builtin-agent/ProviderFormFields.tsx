import type * as DTO from '../../lib/api/generated';
import { FormField, Icon, LinkButton, Reveal, Segmented, TagInput, TextInput } from '../../design';
import { useLanguage, useT } from '../../lib/i18n';
import { regionOf, type Provider } from './providers';
import type { ProviderFormState } from './formState';
import css from './BuiltinSignIn.module.css';

export function ProviderFields({
  form,
  preset,
  editing,
  reason,
  canSubmit,
  onPatch,
  onSubmit,
}: {
  form: ProviderFormState;
  preset: Provider | undefined;
  editing: boolean;
  reason: string | null;
  canSubmit: boolean;
  onPatch: (patch: Partial<ProviderFormState>) => void;
  onSubmit: () => void;
}) {
  const t = useT();
  const language = useLanguage();
  const custom = form.choice === 'custom';
  const protocols: { value: DTO.HarnessApiProtocol; label: string }[] = [
    { value: 'openai-completions', label: t('builtinAgent.protocolCompletions') },
    { value: 'openai-responses', label: t('builtinAgent.protocolResponses') },
    { value: 'anthropic-messages', label: t('builtinAgent.protocolAnthropic') },
  ];
  const onEnter = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter' && !e.nativeEvent.isComposing && canSubmit) onSubmit();
  };
  const keyField = (
    <FormField
      label={t('builtinAgent.key')}
      error={reason}
      aside={
        preset && (
          <a href={regionOf(preset, language).key_url} target="_blank" rel="noreferrer">
            {t('builtinAgent.getKey')}
            <Icon name="out" size={12} />
          </a>
        )
      }
    >
      <TextInput
        size="sm"
        mono
        secret
        value={form.key}
        onChange={(key) => onPatch({ key })}
        invalid={!!reason}
        placeholder={t(editing ? 'builtinAgent.keepKey' : 'builtinAgent.pasteKey')}
        aria-label={t('builtinAgent.key')}
        onKeyDown={onEnter}
      />
    </FormField>
  );
  const nameField = (
    <FormField label={t('builtinAgent.nameLabel')}>
      <TextInput
        size="sm"
        value={form.name}
        onChange={(name) => onPatch({ name })}
        placeholder={preset ? preset.name[language] : t('builtinAgent.namePlaceholder')}
        aria-label={t('builtinAgent.nameLabel')}
      />
    </FormField>
  );
  const urlField = (
    <FormField label={t('builtinAgent.baseUrl')}>
      <TextInput
        size="sm"
        mono
        value={form.url}
        onChange={(url) => onPatch({ url })}
        placeholder="https://"
        aria-label={t('builtinAgent.baseUrl')}
      />
    </FormField>
  );
  const protocolField = (
    <FormField label={t('builtinAgent.protocol')}>
      <Segmented
        size="sm"
        options={protocols}
        value={form.protocol}
        onChange={(protocol) => onPatch({ protocol })}
      />
    </FormField>
  );
  const modelsField = (
    <FormField label={t('builtinAgent.manualModels')}>
      <TagInput
        values={form.manualModels}
        onChange={(manualModels) => onPatch({ manualModels })}
        placeholder={t('builtinAgent.manualModelsPlaceholder')}
        removeLabel={t('builtinAgent.removeModel')}
        aria-label={t('builtinAgent.manualModels')}
      />
    </FormField>
  );

  if (custom) {
    return (
      <>
        {nameField}
        {urlField}
        {keyField}
        {protocolField}
        {modelsField}
      </>
    );
  }
  return (
    <>
      {keyField}
      <div>
        <LinkButton onClick={() => onPatch({ advanced: !form.advanced })}>
          {t('builtinAgent.advanced')}
        </LinkButton>
      </div>
      <Reveal open={form.advanced}>
        <div className={css.form}>
          {nameField}
          {urlField}
          {protocolField}
          {modelsField}
        </div>
      </Reveal>
    </>
  );
}
