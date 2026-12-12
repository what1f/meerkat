import { useState } from 'react';
import { BrandMark, OptionColumn, SearchField, StatusDot, type Status } from '../../design';
import { Lever } from '../../scene';
import { useT } from '../../lib/i18n';
import { builtinAccounts } from '../builtin-agent';
import { harnessName, levelLabel } from './labels';
import type { MemberDraftState } from './MemberConsole';
import { isBrand } from './MemberCard';
import { defaultLevel, needsSignIn } from './harnessDraft';
import { ModelColumn } from './ModelColumn';
import css from './MemberBench.module.css';

export type BrainDraft = Pick<
  MemberDraftState,
  | 'draft'
  | 'set'
  | 'machine'
  | 'machines'
  | 'harnesses'
  | 'models'
  | 'modelsLoading'
  | 'retryModels'
>;

export const brainLevels = (m: BrainDraft) => {
  const { draft } = m;
  const harness = m.harnesses.find((h) => h.harness_id === draft.harness_id);
  const model = m.models.find((x) => x.model_id === draft.model);
  const levels = model?.supported_thinking_levels.length
    ? model.supported_thinking_levels
    : (harness?.supported_thinking_levels ?? []);
  return { harness, levels, level: Math.max(0, levels.indexOf(draft.thinking_level)) };
};

// Office, AI, model and thinking: each column narrows the next. Without
// `place` the office is already settled and only the AI is picked.
export function BrainColumns({
  m,
  place,
  onSignIn,
}: {
  m: BrainDraft;
  place?: Status;
  onSignIn: (providerId?: string) => void;
}) {
  const t = useT();
  const [query, setQuery] = useState('');
  const { draft, machine } = m;
  const onMachine = machine?.harnesses.length ? machine.harnesses : m.harnesses;
  const { levels, level } = brainLevels(m);
  const signedOut = needsSignIn(machine, draft.harness_id);
  const thinks = !signedOut && levels.length > 0;
  const needle = query.trim().toLowerCase();
  const shown = m.models.filter((x) =>
    `${x.model_id} ${x.display_name} ${x.provider_name ?? ''}`.toLowerCase().includes(needle),
  );
  const online = (state: string) => state === 'running';
  const dot = (x: { machine_id: string; observed_state: string }): Status =>
    x.machine_id === draft.machine_id && place
      ? place
      : x.observed_state === 'running'
        ? 'ok'
        : x.observed_state === 'error'
          ? 'err'
          : x.observed_state === 'starting'
            ? 'busy'
            : 'idle';
  const pickModel = (id: string, supported: string[]) =>
    m.set({
      model: id,
      thinking_level: supported.includes(draft.thinking_level)
        ? draft.thinking_level
        : defaultLevel(supported),
    });

  const qualifyCustomModel = (raw: string) => {
    if (draft.harness_id !== 'builtin') return raw;
    const accounts = builtinAccounts(machine);
    if (accounts.some((a) => raw.startsWith(`${a.id}/`))) return raw;
    const active = m.models.find((x) => x.model_id === draft.model)?.provider_id;
    const target = active ?? accounts.find((a) => a.status !== 'error')?.id ?? accounts[0]?.id;
    return target ? `${target}/${raw}` : raw;
  };

  return (
    <div className={css.brain} data-place={!!place || undefined}>
      <SearchField
        value={query}
        onChange={setQuery}
        placeholder={t('members.searchModel')}
        autoFocus
        onEnter={(v) => {
          if (signedOut) return;
          const custom = v.trim();
          if (!custom) return;
          pickModel(qualifyCustomModel(custom), levels);
          setQuery('');
        }}
      />
      <div className={css.columns} data-thinks={thinks || undefined}>
        {place && (
          <OptionColumn title={t('members.place')}>
            {m.machines.map((x) => (
              <OptionColumn.Item
                key={x.machine_id}
                selected={x.machine_id === draft.machine_id}
                dimmed={!online(x.observed_state)}
                leading={<StatusDot status={dot(x)} />}
                onSelect={() => m.set({ machine_id: x.machine_id })}
              >
                {x.display_name}
              </OptionColumn.Item>
            ))}
          </OptionColumn>
        )}
        <OptionColumn title={t('members.ai')}>
          {onMachine.map((x) => (
            <OptionColumn.Item
              key={x.harness_id}
              selected={x.harness_id === draft.harness_id}
              dimmed={x.availability !== 'available'}
              leading={isBrand(x.harness_id) ? <BrandMark brand={x.harness_id} size={16} /> : null}
              onSelect={() =>
                x.harness_id !== draft.harness_id &&
                m.set({ harness_id: x.harness_id, model: '', thinking_level: '' })
              }
            >
              {harnessName(x, x.harness_id)}
            </OptionColumn.Item>
          ))}
        </OptionColumn>
        <ModelColumn
          machine={machine}
          harnessId={draft.harness_id}
          selectedModel={draft.model}
          models={m.models}
          shown={shown}
          query={query}
          loading={m.modelsLoading}
          signedOut={signedOut}
          onPick={pickModel}
          onRetry={m.retryModels}
          onSignIn={onSignIn}
        />
        {thinks && (
          <OptionColumn
            title={t('members.thinking')}
            control={
              <Lever
                levels={levels.map(levelLabel)}
                value={level}
                onChange={(i) => m.set({ thinking_level: levels[i] ?? '' })}
                aria-label={t('members.thinking')}
              />
            }
          />
        )}
      </div>
    </div>
  );
}
