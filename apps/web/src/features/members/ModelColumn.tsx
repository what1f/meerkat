import type * as DTO from '../../lib/api/generated';
import {
  BrandMark,
  Icon,
  IconButton,
  LinkButton,
  modelBrand,
  OptionColumn,
  Spinner,
  StatusDot,
} from '../../design';
import { useT } from '../../lib/i18n';
import { useRefreshBuiltinModels } from '../../lib/queries/builtinAgent';
import { builtinAccounts, providerOfAccount } from '../builtin-agent';
import { named, sourceOf } from './labels';

const accountMark = (account: DTO.HarnessAccount) => {
  if (account.method === 'chatgpt') return <BrandMark brand="openai" size={12} />;
  const found = providerOfAccount(account);
  return found ? <BrandMark brand={found.mark} size={12} /> : <Icon name="key" size={12} />;
};

export function ModelColumn({
  machine,
  harnessId,
  selectedModel,
  models,
  shown,
  query,
  loading,
  signedOut,
  onPick,
  onRetry,
  onSignIn,
}: {
  machine: DTO.MachineCatalogItem | undefined;
  harnessId: string;
  selectedModel: string;
  models: DTO.ModelCatalogItem[];
  shown: DTO.ModelCatalogItem[];
  query: string;
  loading: boolean;
  signedOut: boolean;
  onPick: (id: string, supported: string[]) => void;
  onRetry: () => void;
  onSignIn: (providerId?: string) => void;
}) {
  const t = useT();
  const refresh = useRefreshBuiltinModels();
  const isBuiltin = harnessId === 'builtin';
  const accounts = isBuiltin ? builtinAccounts(machine) : [];
  const grouped = isBuiltin && accounts.length > 1;
  const hasError = accounts.some((a) => a.status === 'error');
  const online = machine?.observed_state === 'running';
  const twins = (x: DTO.ModelCatalogItem) =>
    !grouped && models.filter((y) => named(y) === named(x)).length > 1;

  const renderItem = (x: DTO.ModelCatalogItem) => {
    const brand = modelBrand(x.model_id, x.display_name);
    return (
      <OptionColumn.Item
        key={x.model_id}
        mono={!x.display_name}
        leading={brand ? <BrandMark brand={brand} size={16} /> : null}
        selected={x.model_id === selectedModel}
        dimmed={!x.available}
        hint={twins(x) ? (x.provider_name ?? sourceOf(x.model_id)) : undefined}
        onSelect={() => onPick(x.model_id, x.supported_thinking_levels)}
      >
        {named(x)}
      </OptionColumn.Item>
    );
  };

  const action =
    isBuiltin && !signedOut && machine ? (
      <>
        <IconButton
          icon="refresh"
          size="xs"
          spinning={refresh.isPending && !refresh.variables?.provider_id}
          label={t('builtinAgent.refreshModels')}
          onClick={() => refresh.mutate({ machine_id: machine.machine_id })}
        />
        <IconButton
          icon="settings"
          size="xs"
          alert={hasError}
          label={t('builtinAgent.manageServices')}
          onClick={() => onSignIn()}
        />
      </>
    ) : undefined;

  const trimmed = query.trim().toLowerCase();
  const groupedBody = () => {
    const sections = accounts.flatMap((account) => {
      const items = shown.filter((x) => x.provider_id === account.id);
      if (trimmed && items.length === 0 && account.status !== 'error') return [];
      const busy = refresh.isPending && refresh.variables?.provider_id === account.id;
      return [
        <OptionColumn.Group
          key={`g:${account.id}`}
          leading={accountMark(account)}
          action={
            machine && (
              <>
                <IconButton
                  icon="refresh"
                  size="xs"
                  spinning={busy}
                  label={t('builtinAgent.refreshModels')}
                  onClick={() =>
                    refresh.mutate({ machine_id: machine.machine_id, provider_id: account.id })
                  }
                />
                {account.status === 'error' && (
                  <IconButton
                    icon="settings"
                    size="xs"
                    alert
                    label={t('builtinAgent.errorStatus')}
                    onClick={() => onSignIn(account.id)}
                  />
                )}
              </>
            )
          }
        >
          {account.name}
        </OptionColumn.Group>,
        ...(account.status === 'error' && items.length === 0
          ? [
              <OptionColumn.Item
                key={`err:${account.id}`}
                leading={<StatusDot status="err" />}
                onSelect={() => onSignIn(account.id)}
              >
                {t('builtinAgent.errorStatus')}
              </OptionColumn.Item>,
            ]
          : items.map(renderItem)),
      ];
    });
    const ungrouped = shown.filter((x) => !x.provider_id).map(renderItem);
    return [...sections, ...ungrouped];
  };

  const empty =
    !signedOut && shown.length === 0 && (!grouped || !hasError) ? (
      loading ? (
        <Spinner size="sm" />
      ) : models.length > 0 ? (
        <span>{t('members.noMatchingModel')}</span>
      ) : (
        <>
          <span>{t('members.noModels')}</span>
          {online && <LinkButton onClick={onRetry}>{t('members.retry')}</LinkButton>}
        </>
      )
    ) : undefined;

  return (
    <OptionColumn title={t('members.model')} action={action} empty={empty}>
      {signedOut ? (
        <OptionColumn.Item leading={<Icon name="plus" size={16} />} onSelect={() => onSignIn()}>
          {t('builtinAgent.connectModel')}
        </OptionColumn.Item>
      ) : grouped ? (
        groupedBody()
      ) : (
        shown.map(renderItem)
      )}
    </OptionColumn>
  );
}
