import type * as DTO from '../../lib/api/generated';
import { ActionList, BrandMark, Button, Icon, IconButton, LinkButton } from '../../design';
import { useT } from '../../lib/i18n';
import { providerOfAccount } from './providers';

const markFor = (account: DTO.HarnessAccount) => {
  if (account.method === 'chatgpt') return <BrandMark brand="openai" size={16} />;
  const found = providerOfAccount(account);
  return found ? <BrandMark brand={found.mark} size={16} /> : <Icon name="key" size={15} />;
};

export function ProviderList({
  accounts,
  confirming,
  refreshingId,
  onEdit,
  onRefresh,
  onConfirm,
  onRemove,
}: {
  accounts: DTO.HarnessAccount[];
  confirming: string | null;
  refreshingId: string | null;
  onEdit: (account: DTO.HarnessAccount) => void;
  onRefresh: (providerId: string) => void;
  onConfirm: (providerId: string | null) => void;
  onRemove: (providerId: string) => void;
}) {
  const t = useT();
  return (
    <ActionList>
      {accounts.map((account) => {
        const busy = refreshingId === account.id;
        const asking = confirming === account.id;
        return (
          <ActionList.Row
            key={account.id}
            leading={markFor(account)}
            title={account.name}
            subtitle={account.label ?? undefined}
            status={account.status === 'error' ? 'err' : 'ok'}
            statusTip={account.status === 'error' ? t('builtinAgent.errorStatus') : undefined}
            active={busy || asking}
            onClick={() => onEdit(account)}
            actions={
              asking ? (
                <>
                  <Button variant="danger" size="sm" onClick={() => onRemove(account.id)}>
                    {t('builtinAgent.confirmRemove')}
                  </Button>
                  <LinkButton onClick={() => onConfirm(null)}>
                    {t('builtinAgent.cancel')}
                  </LinkButton>
                </>
              ) : (
                <>
                  <IconButton
                    icon="refresh"
                    size="xs"
                    spinning={busy}
                    label={t('builtinAgent.refreshModels')}
                    onClick={() => onRefresh(account.id)}
                  />
                  <LinkButton onClick={() => onEdit(account)}>{t('builtinAgent.edit')}</LinkButton>
                  <LinkButton onClick={() => onConfirm(account.id)}>
                    {t('builtinAgent.remove')}
                  </LinkButton>
                </>
              )
            }
          />
        );
      })}
    </ActionList>
  );
}
