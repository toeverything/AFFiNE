import { DocService } from '@affine/core/modules/doc/services/doc';
import {
  type DocPermissionActions,
  GuardService,
  type WorkspacePermissionActions,
} from '@affine/core/modules/permissions';
import {
  useLiveData,
  useService,
  useServiceOptional,
} from '@toeverything/infra';
import { useEffect, useMemo } from 'react';

export const useGuard = <
  T extends WorkspacePermissionActions | DocPermissionActions,
>(
  action: T,
  ...args: T extends DocPermissionActions ? [string] : []
) => {
  const guardService = useService(GuardService);
  const doc = useServiceOptional(DocService)?.doc;
  const draftPermission =
    !!doc?.draft &&
    doc.id === args[0] &&
    (action === 'Doc_Update' || action === 'Doc_Read');
  useEffect(() => {
    if (draftPermission) guardService.revalidateCan('Workspace_CreateDoc');
    else guardService.revalidateCan(action, ...args);
    // oxlint-disable-next-line react/exhaustive-deps
  }, [action, draftPermission, guardService, ...args]);

  const livedata$ = useMemo(
    () => {
      return draftPermission
        ? guardService.can$('Workspace_CreateDoc')
        : guardService.can$(action, ...args);
    },
    // oxlint-disable-next-line react/exhaustive-deps
    [action, draftPermission, guardService, ...args]
  );

  const can = useLiveData(livedata$);
  return can;
};
