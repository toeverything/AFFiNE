import {
  catchErrorInto,
  effect,
  exhaustMapWithTrailing,
  fromPromise,
  LiveData,
  onComplete,
  onStart,
  Service,
  smartRetry,
} from '@toeverything/infra';
import { tap } from 'rxjs';

import type { WorkspaceService } from '../../workspace';
import type {
  SelfhostLicense,
  SelfhostLicenseStore,
} from '../stores/selfhost-license';

export class SelfhostLicenseService extends Service {
  constructor(
    private readonly store: SelfhostLicenseStore,
    private readonly workspaceService: WorkspaceService
  ) {
    super();
  }
  license$ = new LiveData<SelfhostLicense | null>(null);
  hasLoaded$ = new LiveData(false);
  isRevalidating$ = new LiveData(false);
  error$ = new LiveData<any | null>(null);

  revalidate = effect(
    exhaustMapWithTrailing(() => {
      return fromPromise(async signal => {
        const currentWorkspaceId = this.workspaceService.workspace.id;
        if (!currentWorkspaceId) {
          return undefined; // no subscription if no user
        }
        return await this.store.getLicense(currentWorkspaceId, signal);
      }).pipe(
        smartRetry(),
        tap({
          next: data => {
            if (data !== undefined) {
              this.license$.next(data);
              this.hasLoaded$.next(true);
            }
          },
          error: () => {
            this.hasLoaded$.next(false);
          },
        }),
        catchErrorInto(this.error$),
        onStart(() => {
          this.isRevalidating$.next(true);
          this.error$.next(null);
        }),
        onComplete(() => this.isRevalidating$.next(false))
      );
    })
  );

  async activateLicense(workspaceId: string, licenseKey: string) {
    return await this.store.activate(workspaceId, licenseKey);
  }

  async deactivateLicense(workspaceId: string) {
    return await this.store.deactivate(workspaceId);
  }

  async installLicense(workspaceId: string, licenseFile: File) {
    return await this.store.installLicense(workspaceId, licenseFile);
  }

  clear() {
    this.license$.next(null);
    this.error$.next(null);
    this.hasLoaded$.next(false);
  }
}
