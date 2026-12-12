import type * as DTO from '../../lib/api/generated';
import type { Language, MessageKey } from '../../lib/i18n';
import { providerOfAccount, providers, regionOf } from './providers';

export const signInReasons: Record<string, MessageKey> = {
  invalid_key: 'builtinAgent.invalidKey',
  unreachable: 'builtinAgent.unreachable',
  no_models: 'builtinAgent.noModels',
};

export type ProviderFormState = {
  choice: string;
  name: string;
  url: string;
  key: string;
  protocol: DTO.HarnessApiProtocol;
  manualModels: string[];
  advanced: boolean;
};

export const blankForm = (choice: string, language: Language): ProviderFormState => {
  const preset = providers.find((p) => p.id === choice);
  return {
    choice,
    name: preset ? preset.name[language] : '',
    url: preset ? regionOf(preset, language).base_url : '',
    key: '',
    protocol: preset?.protocol ?? 'openai-completions',
    manualModels: [],
    advanced: false,
  };
};

export const formFromAccount = (
  account: DTO.HarnessAccount,
  language: Language,
): ProviderFormState => {
  if (account.method === 'chatgpt') return blankForm('chatgpt', language);
  const preset = providerOfAccount(account);
  return {
    choice: preset?.id ?? 'custom',
    name: account.name,
    url: account.base_url ?? (preset ? regionOf(preset, language).base_url : ''),
    key: '',
    protocol: account.protocol ?? preset?.protocol ?? 'openai-completions',
    manualModels: [...account.manual_models],
    advanced: !preset || account.manual_models.length > 0,
  };
};

export const isFormReady = (form: ProviderFormState, editing: boolean): boolean => {
  if (form.choice === 'chatgpt') return true;
  const custom = form.choice === 'custom';
  const preset = providers.find((p) => p.id === form.choice);
  return (
    (editing || form.key.trim() !== '') &&
    (!custom || (form.name.trim() !== '' && form.url.trim() !== '')) &&
    (custom || form.url.trim() !== '' || !!preset)
  );
};

export const buildSignInRequest = (
  machine_id: string,
  form: ProviderFormState,
  editing: DTO.HarnessAccount | null,
  language: Language,
): DTO.BuiltinAgentSignInRequest => {
  if (form.choice === 'chatgpt') {
    return { workspace: null, machine_id, method: 'chatgpt' };
  }
  const preset = providers.find((p) => p.id === form.choice);
  return {
    workspace: null,
    machine_id,
    method: 'api_key',
    provider_id: editing?.id,
    name: form.name.trim() || preset?.name[language] || '',
    preset: preset?.id ?? 'custom',
    protocol: form.protocol,
    base_url: form.url.trim() || (preset ? regionOf(preset, language).base_url : ''),
    api_key: form.key.trim() || undefined,
    manual_models: form.manualModels,
  };
};
