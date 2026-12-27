import { useQueryClient } from "@tanstack/react-query";
import { getListBlockedQueryKey } from "@/api/blocklist/blocklist";
import {
  getGetImportQueryKey,
  getListImportFindingsQueryKey,
  getListImportsQueryKey,
  useAcknowledgeImportFindings,
  useAdoptImport,
  useDecideImportItems,
  useDiscardImport,
  useMatchImportItem,
} from "@/api/imports/imports";
import type { ImportDecision, ImportDetail, TitleRef } from "@/api/schemas";
import { reportFailure } from "@/components/ui/error-state";
import { toast } from "@/components/ui/toast";
import { invalidateTracking } from "@/features/library/entry";
import { isApiProblem } from "@/lib/api-client";

/**
 * Everything that can be decided about an import. Each decision is kept by
 * the server, which answers with the import as it now stands, so the page
 * shows what was stored, and a reload shows the same. Only `adopt` changes
 * the library.
 */
export function usePlan(importId: string) {
  const queryClient = useQueryClient();
  const detailKey = getGetImportQueryKey(importId);
  const show = (detail: ImportDetail) => {
    queryClient.setQueryData(detailKey, detail);
    void queryClient.invalidateQueries({ queryKey: getListImportsQueryKey() });
  };
  const refetch = () => queryClient.invalidateQueries({ queryKey: detailKey });
  const onError = (error: unknown) => {
    reportFailure(error);
    void refetch();
  };

  const match = useMatchImportItem({ mutation: { onSuccess: show, onError } });
  const decide = useDecideImportItems({
    mutation: { onSuccess: show, onError },
  });
  const acknowledge = useAcknowledgeImportFindings({
    mutation: {
      onSuccess: (detail) => {
        show(detail);
        void queryClient.invalidateQueries({
          queryKey: getListImportFindingsQueryKey(importId),
        });
      },
      onError,
    },
  });
  const adopt = useAdoptImport({
    mutation: {
      onSuccess: (detail) => {
        show(detail);
        void invalidateTracking(queryClient);
        void queryClient.invalidateQueries({
          queryKey: getListBlockedQueryKey(),
        });
        toast({ tone: "success", title: "Import adopted" });
      },
      onError: (error) => {
        // The rows that changed are planned again; the page says so itself.
        if (isApiProblem(error) && error.kind === "import-plan-outdated") {
          void refetch();
        } else onError(error);
      },
    },
  });
  const discard = useDiscardImport({
    mutation: {
      onSuccess: () => {
        void queryClient.invalidateQueries({
          queryKey: getListImportsQueryKey(),
        });
        toast({ tone: "success", title: "Import discarded" });
        return refetch();
      },
      onError,
    },
  });

  return {
    match: (row: number, title: TitleRef) =>
      match.mutate({ id: importId, row, data: { title } }),
    decide: (decision: ImportDecision) =>
      decide.mutate({ id: importId, data: decision }),
    /** Every unexpected part of the file at once, or those numbered. */
    acknowledge: (numbers?: number[]) =>
      acknowledge.mutate({ id: importId, data: { numbers } }),
    adopt: () => adopt.mutate({ id: importId }),
    discard: () => discard.mutate({ id: importId }),
    adopting: adopt.isPending,
    /** Whether any decision is on its way, so none is taken over it. */
    busy:
      match.isPending ||
      decide.isPending ||
      acknowledge.isPending ||
      adopt.isPending ||
      discard.isPending,
  };
}

export type PlanActions = ReturnType<typeof usePlan>;
