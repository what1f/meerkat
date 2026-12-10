import { useState } from 'react';
import type * as DTO from '../../lib/api/generated';
import { useToast } from '../../design';
import {
  useEnableRemoteAccess,
  usePairingCode,
  useSetRemoteAccess,
} from '../../lib/queries/machines';
import { useT } from '../../lib/i18n';
import './messages';

type Session = {
  id: number;
  open: boolean;
  // Machines that were already here when the dialog opened; anything else is the new one.
  known: ReadonlySet<string> | null;
  access: DTO.RemoteAccess | null;
  invalid: boolean;
};
export type Pairing = ReturnType<typeof usePairing>;

export function usePairing() {
  const t = useT();
  const toast = useToast();
  const enable = useEnableRemoteAccess();
  const setRemote = useSetRemoteAccess();
  const [session, setSession] = useState<Session>({
    id: 0,
    open: false,
    known: null,
    access: null,
    invalid: false,
  });
  const code = usePairingCode(session.open && !!session.access?.address, session.id);
  const update = (id: number, next: Partial<Session>) =>
    setSession((s) => (s.id === id && s.open ? { ...s, ...next } : s));
  return {
    ...session,
    code: code.data ?? null,
    codeFailed: code.isError,
    pending: enable.isPending || setRemote.isPending,
    start: async (known: string[]) => {
      const id = session.id + 1;
      setSession({
        id,
        open: true,
        known: new Set(known),
        access: null,
        invalid: false,
      });
      try {
        update(id, { access: await enable.mutateAsync() });
      } catch {
        toast({ message: t('office.pairFailed') });
      }
    },
    apply: async (address: string) => {
      try {
        update(session.id, { access: await setRemote.mutateAsync({ address }), invalid: false });
      } catch {
        update(session.id, { invalid: true });
      }
    },
    close: () => setSession((s) => ({ ...s, open: false })),
  };
}
