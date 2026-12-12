import type * as DTO from '../../lib/api/generated';

export const builtinAccounts = (
  machine: DTO.MachineCatalogItem | undefined,
): DTO.HarnessAccount[] =>
  machine?.harnesses.find((h) => h.harness_id === 'builtin')?.accounts ?? [];
