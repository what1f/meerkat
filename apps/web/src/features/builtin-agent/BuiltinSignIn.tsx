import { useState } from 'react';
import type * as DTO from '../../lib/api/generated';
import { Button, Dialog, Icon, IconButton, LinkButton } from '../../design';
import { useLanguage, useT, type MessageKey } from '../../lib/i18n';
import {
  useBuiltinSignIn,
  useBuiltinSignOut,
  useRefreshBuiltinModels,
} from '../../lib/queries/builtinAgent';
import { builtinAccounts } from './account';
import {
  blankForm,
  buildSignInRequest,
  formFromAccount,
  isFormReady,
  signInReasons,
  type ProviderFormState,
} from './formState';
import { ProviderForm } from './ProviderForm';
import { ProviderList } from './ProviderList';
import css from './BuiltinSignIn.module.css';

export function BuiltinSignInDialog({
  machine,
  open,
  initialProviderId,
  onClose,
  onSignedIn,
}: {
  machine: DTO.MachineCatalogItem;
  open: boolean;
  initialProviderId?: string | null;
  onClose: () => void;
  onSignedIn?: () => void;
}) {
  const t = useT();
  const language = useLanguage();
  const accounts = builtinAccounts(machine);
  const hasChatgpt = accounts.some((a) => a.method === 'chatgpt');
  const initialEdit = initialProviderId
    ? (accounts.find((a) => a.id === initialProviderId) ?? null)
    : null;
  const [view, setView] = useState<'list' | 'form'>(
    initialEdit || accounts.length === 0 ? 'form' : 'list',
  );
  const [editing, setEditing] = useState<DTO.HarnessAccount | null>(initialEdit);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [form, setForm] = useState<ProviderFormState>(() =>
    initialEdit
      ? formFromAccount(initialEdit, language)
      : blankForm(hasChatgpt ? 'deepseek' : 'chatgpt', language),
  );
  const signOut = useBuiltinSignOut();
  const refresh = useRefreshBuiltinModels();
  const signIn = useBuiltinSignIn(() => {
    onSignedIn?.();
    setEditing(null);
    setView('list');
  });

  const close = () => {
    signIn.cancel();
    onClose();
  };
  const openAdd = () => {
    signIn.cancel();
    setEditing(null);
    setConfirming(null);
    setForm(blankForm(hasChatgpt ? 'deepseek' : 'chatgpt', language));
    setView('form');
  };
  const openEdit = (account: DTO.HarnessAccount) => {
    signIn.cancel();
    setEditing(account);
    setConfirming(null);
    setForm(formFromAccount(account, language));
    setView('form');
  };
  const remove = (provider_id: string) =>
    signOut.mutate(
      { machine_id: machine.machine_id, provider_id },
      {
        onSuccess: () => {
          setConfirming(null);
          if (accounts.length <= 1) close();
          else setView('list');
        },
      },
    );

  const browser = form.choice === 'chatgpt';
  const ready = isFormReady(form, editing !== null);
  const reason = signIn.failed
    ? t(signInReasons[signIn.reason ?? ''] ?? 'builtinAgent.failed')
    : null;
  const submit = () =>
    signIn.start(buildSignInRequest(machine.machine_id, form, editing, language));
  const canGoBack = view === 'form' && accounts.length > 0;
  const title =
    view === 'list'
      ? t('builtinAgent.manageTitle').replace('{machine}', machine.display_name)
      : editing
        ? t('builtinAgent.editTitle').replace('{name}', editing.name)
        : t('builtinAgent.addTitle');
  const submitLabel: MessageKey = browser
    ? editing
      ? 'builtinAgent.reSignIn'
      : 'builtinAgent.openBrowser'
    : editing
      ? 'builtinAgent.save'
      : 'builtinAgent.connect';

  const footer =
    view === 'list' ? (
      <div className={css.split}>
        <Button variant="primary" leading={<Icon name="plus" size={15} />} onClick={openAdd}>
          {t('builtinAgent.addService')}
        </Button>
        <Button variant="quiet" onClick={close}>
          {t('builtinAgent.done')}
        </Button>
      </div>
    ) : (
      <div className={css.split}>
        {editing ? (
          <LinkButton onClick={() => remove(editing.id)}>{t('builtinAgent.remove')}</LinkButton>
        ) : (
          <span />
        )}
        <div className={css.foot}>
          <Button variant="quiet" onClick={canGoBack ? () => setView('list') : close}>
            {t('builtinAgent.cancel')}
          </Button>
          <Button
            variant="primary"
            disabled={!ready}
            loading={signIn.waiting}
            leading={browser ? <Icon name="out" size={15} /> : undefined}
            onClick={submit}
          >
            {t(submitLabel)}
          </Button>
        </div>
      </div>
    );

  return (
    <Dialog
      open={open}
      onClose={close}
      title={title}
      size="md"
      leading={
        canGoBack ? (
          <IconButton
            icon="chevl"
            size="xs"
            label={t('builtinAgent.back')}
            onClick={() => {
              signIn.cancel();
              setView('list');
            }}
          />
        ) : undefined
      }
      footer={footer}
    >
      {view === 'list' ? (
        <ProviderList
          accounts={accounts}
          confirming={confirming}
          refreshingId={refresh.isPending ? (refresh.variables?.provider_id ?? null) : null}
          onEdit={openEdit}
          onRefresh={(provider_id) =>
            refresh.mutate({ machine_id: machine.machine_id, provider_id })
          }
          onConfirm={setConfirming}
          onRemove={remove}
        />
      ) : (
        <ProviderForm
          form={form}
          editing={editing}
          hasChatgpt={hasChatgpt}
          waiting={signIn.waiting}
          reason={reason}
          canSubmit={ready}
          onChoice={(next) => {
            signIn.cancel();
            setForm(blankForm(next, language));
          }}
          onPatch={(patch) => setForm((prev) => ({ ...prev, ...patch }))}
          onSubmit={submit}
        />
      )}
    </Dialog>
  );
}
