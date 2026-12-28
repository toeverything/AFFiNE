import { Button, ConfirmModal, Input, Modal, notify } from '@affine/component';
import { SettingRow } from '@affine/component/setting-components';
import { useEnableCloud } from '@affine/core/components/hooks/affine/use-enable-cloud';
import { useAsyncCallback } from '@affine/core/components/hooks/affine-async-hooks';
import { useMutation } from '@affine/core/components/hooks/use-mutation';
import {
  SelfhostLicenseService,
  ServerService,
  WorkspaceSubscriptionService,
} from '@affine/core/modules/cloud';
import { WorkspacePermissionService } from '@affine/core/modules/permissions';
import { WorkspaceQuotaService } from '@affine/core/modules/quota';
import { UrlService } from '@affine/core/modules/url';
import { WorkspaceService } from '@affine/core/modules/workspace';
import { UserFriendlyError } from '@affine/error';
import {
  createSelfhostCustomerPortalMutation,
  isFreeSelfhostedOss,
  LicenseActivationMode,
  LicenseScopeKind,
  SubscriptionVariant,
} from '@affine/graphql';
import { Trans, useI18n } from '@affine/i18n';
import { useLiveData, useService } from '@toeverything/infra';
import { cssVarV2 } from '@toeverything/theme/v2';
import clsx from 'clsx';
import {
  type MouseEvent,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from 'react';

import * as styles from './styles.css';
import { UploadLicenseModal } from './upload-license-modal';

const SELFHOST_PURCHASE_URL =
  'https://app.affine.pro/subscribe?plan=selfhost-team&from_selfhost=1';

export const SelfHostTeamCard = () => {
  const t = useI18n();

  const workspace = useService(WorkspaceService).workspace;
  const serverService = useService(ServerService);
  const urlService = useService(UrlService);
  const isFreeOss = useLiveData(
    serverService.server.config$.selector(c => isFreeSelfhostedOss(c))
  );
  const workspaceQuotaService = useService(WorkspaceQuotaService);
  const workspaceSubscriptionService = useService(WorkspaceSubscriptionService);

  const permission = useService(WorkspacePermissionService).permission;
  const isTeam = useLiveData(permission.isTeam$);
  const workspaceQuota = useLiveData(workspaceQuotaService.quota.quota$);
  const confirmEnableCloud = useEnableCloud();
  const isLocalWorkspace = workspace.flavour === 'local';

  const [openModal, setOpenModal] = useState(false);
  const [openUploadModal, setOpenUploadModal] = useState(false);
  const [loading, setLoading] = useState(false);
  const selfhostLicenseService = useService(SelfhostLicenseService);
  const license = useLiveData(selfhostLicenseService.license$);
  const hasLoaded = useLiveData(selfhostLicenseService.hasLoaded$);
  const licenseError = useLiveData(selfhostLicenseService.error$);
  const isLicenseConfirmed = hasLoaded && !licenseError;
  const hasLicense = !!license;
  const isReadOnly = Boolean(license?.readOnly);
  const isOffline =
    license?.activationMode === LicenseActivationMode.Offline ||
    license?.activationMode === LicenseActivationMode.Embedded;
  const isOneTimePurchase = license?.variant === SubscriptionVariant.Onetime;

  const revalidate = useCallback(() => {
    permission.revalidate();
    workspaceQuotaService.quota.revalidate();
    workspaceSubscriptionService.subscription.revalidate();
    if (!isFreeOss) {
      selfhostLicenseService.revalidate();
    }
  }, [
    isFreeOss,
    permission,
    selfhostLicenseService,
    workspaceQuotaService,
    workspaceSubscriptionService,
  ]);

  useEffect(() => {
    revalidate();
  }, [revalidate]);

  const description = useMemo(() => {
    if (isFreeOss) {
      return t[
        'com.affine.settings.workspace.license.self-host-oss.description'
      ]({
        memberCount: workspaceQuota?.humanReadable.memberLimit || '10',
      });
    }
    if (isTeam || hasLicense) {
      const modeLabel =
        license?.activationMode === LicenseActivationMode.Embedded
          ? t['com.affine.settings.workspace.license.mode.embedded']()
          : license?.activationMode === LicenseActivationMode.Offline
            ? isReadOnly
              ? t['com.affine.settings.workspace.license.mode.offline-file']()
              : t['com.affine.settings.workspace.license.mode.offline']()
            : license?.activationMode === LicenseActivationMode.Online
              ? t['com.affine.settings.workspace.license.mode.online']()
              : null;
      const scopeLabel =
        license?.scope === LicenseScopeKind.Instance
          ? t['com.affine.settings.workspace.license.scope.instance']()
          : license?.scope === LicenseScopeKind.Workspace
            ? t['com.affine.settings.workspace.license.scope.workspace']()
            : null;
      return (
        <div>
          <p>
            {license?.expiredAt
              ? t[
                  'com.affine.settings.workspace.license.self-host-team.team.description'
                ]({
                  expirationDate: new Date(
                    license.expiredAt
                  ).toLocaleDateString(),
                  leftDays: Math.floor(
                    // oxlint-disable-next-line react-hooks-js/purity
                    (new Date(license.expiredAt).getTime() - Date.now()) /
                      (1000 * 60 * 60 * 24)
                  ).toLocaleString(),
                })
              : t['com.affine.settings.workspace.license.never-expires']()}
          </p>
          {modeLabel || scopeLabel || isReadOnly ? (
            <div
              className={styles.metaBadges}
              data-testid="self-host-license-meta"
            >
              {modeLabel ? (
                <span className={styles.metaBadge}>{modeLabel}</span>
              ) : null}
              {scopeLabel ? (
                <span className={styles.metaBadge}>{scopeLabel}</span>
              ) : null}
              {isReadOnly ? (
                <span className={styles.metaBadge}>
                  {t['com.affine.settings.workspace.license.read-only']()}
                </span>
              ) : null}
            </div>
          ) : null}
          {license?.organization ? (
            <p className={styles.metaOrg}>
              {t['com.affine.settings.workspace.license.organization']({
                organization: license.organization,
              })}
            </p>
          ) : null}
          {isOneTimePurchase && !isReadOnly ? (
            <p>
              <Trans
                i18nKey="com.affine.settings.workspace.license.self-host-team.team.license"
                components={{ 1: <strong /> }}
              />
            </p>
          ) : null}
        </div>
      );
    }
    return t[
      'com.affine.settings.workspace.license.self-host-team.free.description'
    ]({
      memberCount: workspaceQuota?.humanReadable.memberLimit || '10',
    });
  }, [
    hasLicense,
    isFreeOss,
    isOneTimePurchase,
    isReadOnly,
    isTeam,
    license,
    t,
    workspaceQuota,
  ]);
  const handleOssUpgradeClick = useCallback(
    (event: MouseEvent<HTMLAnchorElement>) => {
      if (!BUILD_CONFIG.isWeb && !BUILD_CONFIG.isMobileWeb) {
        event.preventDefault();
        urlService.openExternal(SELFHOST_PURCHASE_URL);
      }
    },
    [urlService]
  );
  const handleClick = useCallback(() => {
    if (isLocalWorkspace) {
      confirmEnableCloud(workspace);
      return;
    }
    setOpenModal(true);
  }, [confirmEnableCloud, isLocalWorkspace, workspace]);

  const handleOpenUploadModal = useCallback(() => {
    setOpenUploadModal(true);
  }, []);

  const onActivate = useCallback(
    (license: string) => {
      setLoading(true);
      selfhostLicenseService
        .activateLicense(workspace.id, license)
        .then(() => {
          setLoading(false);
          setOpenModal(false);
          revalidate();
          notify.success({
            title:
              t['com.affine.settings.workspace.license.activate-success'](),
          });
        })
        .catch(e => {
          setLoading(false);

          console.error(e);
          const error = UserFriendlyError.fromAny(e);

          notify.error({
            title: error.name,
            message: error.message,
          });
        });
    },
    [revalidate, selfhostLicenseService, t, workspace.id]
  );

  const onDeactivate = useCallback(() => {
    setLoading(true);
    selfhostLicenseService
      .deactivateLicense(workspace.id)
      .then(() => {
        setLoading(false);
        setOpenModal(false);
        revalidate();
        notify.success({
          title:
            t['com.affine.settings.workspace.license.deactivate-success'](),
        });
      })
      .catch(e => {
        setLoading(false);

        console.error(e);
        const error = UserFriendlyError.fromAny(e);

        notify.error({
          title: error.name,
          message: error.message,
        });
      });
  }, [revalidate, selfhostLicenseService, t, workspace.id]);

  const handleConfirm = useCallback(
    (license: string) => {
      if (hasLicense) {
        onDeactivate();
      } else {
        onActivate(license);
      }
    },
    [hasLicense, onActivate, onDeactivate]
  );

  if (isFreeOss) {
    return (
      <div className={styles.planCard} data-testid="self-host-oss-pro-notice">
        <div className={styles.container}>
          <div className={styles.currentPlan}>
            <SettingRow
              spreadCol={false}
              name={t['com.affine.settings.workspace.license.self-host']()}
              desc={description}
            />
          </div>
          <div
            className={clsx(styles.planPrice, {
              hidden: isLocalWorkspace || !workspaceQuota,
            })}
          >
            <span className={styles.seat}>
              {t[
                'com.affine.settings.workspace.license.self-host-team.seats'
              ]()}
            </span>
            <span>
              {workspaceQuota
                ? `${workspaceQuota.memberCount}/${workspaceQuota.memberLimit}`
                : ''}
            </span>
          </div>
        </div>
        <div className={clsx(styles.buttonContainer, 'left')}>
          <a
            href={SELFHOST_PURCHASE_URL}
            target="_blank"
            rel="noopener noreferrer"
            className={styles.ossCtaLink}
            data-testid="self-host-oss-upgrade-cta"
            onClick={handleOssUpgradeClick}
          >
            {t[
              'com.affine.settings.workspace.license.self-host-oss.upgrade-cta'
            ]()}
          </a>
        </div>
      </div>
    );
  }

  return (
    <>
      <div className={styles.planCard}>
        <div className={styles.container}>
          <div className={styles.currentPlan}>
            <SettingRow
              spreadCol={false}
              name={t[
                `com.affine.settings.workspace.license.self-host${isTeam || hasLicense ? '-team' : ''}`
              ]()}
              desc={description}
            />
          </div>
          <div
            className={clsx(styles.planPrice, {
              hidden: isLocalWorkspace,
            })}
          >
            <span className={styles.seat}>
              {t[
                'com.affine.settings.workspace.license.self-host-team.seats'
              ]()}
            </span>
            <span>
              {(isTeam || hasLicense) && license?.quantity
                ? license.quantity
                : `${workspaceQuota?.memberCount}/${workspaceQuota?.memberLimit}`}
            </span>
          </div>
        </div>
        {!isLicenseConfirmed ? null : isReadOnly ? (
          <div className={clsx(styles.buttonContainer, 'left')}>
            <span
              className={styles.tips}
              data-testid="self-host-license-readonly-hint"
            >
              {t['com.affine.settings.workspace.license.read-only-hint']()}
            </span>
          </div>
        ) : (
          <div
            className={clsx(styles.buttonContainer, {
              left: hasLicense || isLocalWorkspace,
            })}
          >
            {!hasLicense && !isLocalWorkspace ? (
              <Button
                variant="plain"
                className={styles.uploadButton}
                onClick={handleOpenUploadModal}
              >
                {t[
                  'com.affine.settings.workspace.license.self-host-team.upload-license-file'
                ]()}
              </Button>
            ) : null}
            <Button
              variant="primary"
              className={styles.activeButton}
              onClick={handleClick}
            >
              {t[
                `com.affine.settings.workspace.license.self-host-team.${hasLicense ? 'deactivate-license' : 'use-purchased-key'}`
              ]()}
            </Button>
          </div>
        )}
      </div>
      {isLicenseConfirmed && !isReadOnly ? (
        <>
          <ActionModal
            open={openModal}
            onOpenChange={setOpenModal}
            hasLicense={hasLicense}
            loading={loading}
            onConfirm={handleConfirm}
            isOneTimePurchase={isOneTimePurchase}
            isOffline={isOffline}
          />
          <UploadLicenseModal
            open={openUploadModal}
            onOpenChange={setOpenUploadModal}
          />
        </>
      ) : null}
    </>
  );
};

const ActionModal = ({
  open,
  onOpenChange,
  hasLicense,
  onConfirm,
  loading,
  isOneTimePurchase,
  isOffline,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  hasLicense: boolean;
  loading: boolean;
  isOneTimePurchase: boolean;
  isOffline: boolean;
  onConfirm: (key: string) => void;
}) => {
  const t = useI18n();
  const [key, setKey] = useState('');

  const workspace = useService(WorkspaceService).workspace;

  const { isMutating, trigger } = useMutation({
    mutation: createSelfhostCustomerPortalMutation,
  });
  const urlService = useService(UrlService);

  const update = useAsyncCallback(async () => {
    await trigger(
      {
        workspaceId: workspace.id,
      },
      {
        onSuccess: data => {
          urlService.openExternal(data.createSelfhostWorkspaceCustomerPortal);
        },
      }
    ).catch(e => {
      const userFriendlyError = UserFriendlyError.fromAny(e);
      notify.error(userFriendlyError);
    });
  }, [trigger, urlService, workspace.id]);

  const handleConfirm = useCallback(() => {
    onConfirm(key);
    setKey('');
  }, [key, onConfirm]);

  const handleOpenChange = useCallback(
    (open: boolean) => {
      setKey('');
      onOpenChange(open);
    },
    [onOpenChange]
  );

  const handleCancel = useCallback(() => {
    setKey('');
    onOpenChange(false);
  }, [onOpenChange]);

  if (hasLicense && (isOneTimePurchase || isOffline)) {
    return (
      <ConfirmModal
        width={480}
        open={open}
        onOpenChange={handleOpenChange}
        title={t[
          `com.affine.settings.workspace.license.deactivate-modal.title`
        ]()}
        description={t[
          'com.affine.settings.workspace.license.deactivate-modal.description-license'
        ]()}
        cancelText={t['Cancel']()}
        cancelButtonOptions={{
          variant: 'secondary',
        }}
        confirmText={t['Confirm']()}
        confirmButtonOptions={{
          loading: loading,
          disabled: loading,
          variant: 'primary',
        }}
        onConfirm={handleConfirm}
        childrenContentClassName={styles.activateModalContent}
      />
    );
  }

  if (hasLicense) {
    return (
      <Modal
        width={480}
        open={open}
        onOpenChange={handleOpenChange}
        title={t[
          `com.affine.settings.workspace.license.deactivate-modal.title`
        ]()}
        description={
          <Trans
            i18nKey="com.affine.settings.workspace.license.deactivate-modal.description"
            components={{
              1: <strong />,
            }}
          />
        }
      >
        <div className={styles.footer}>
          <Button
            variant="secondary"
            onClick={update}
            loading={isMutating}
            disabled={isMutating}
          >
            {t[
              'com.affine.settings.workspace.license.deactivate-modal.manage-payment'
            ]()}
          </Button>
          <div className={styles.rightActions}>
            <Button variant="secondary" onClick={handleCancel}>
              {t['Cancel']()}
            </Button>
            <Button variant="primary" onClick={handleConfirm}>
              {t['Confirm']()}
            </Button>
          </div>
        </div>
      </Modal>
    );
  }

  return (
    <ConfirmModal
      width={480}
      open={open}
      onOpenChange={handleOpenChange}
      title={t['com.affine.settings.workspace.license.activate-modal.title']()}
      description={t[
        'com.affine.settings.workspace.license.activate-modal.description'
      ]()}
      cancelText={t['Cancel']()}
      cancelButtonOptions={{
        variant: 'secondary',
      }}
      contentOptions={{
        ['data-testid' as string]: 'license-modal',
        style: {
          padding: '20px 24px',
        },
      }}
      confirmText={t['Confirm']()}
      confirmButtonOptions={{
        loading: loading,
        variant: 'primary',
        disabled: loading || !key,
      }}
      onConfirm={handleConfirm}
      childrenContentClassName={styles.activateModalContent}
    >
      <Input
        value={key}
        onChange={setKey}
        placeholder="AAAA-AAAA-AAAA-AAAA-AAAA"
      />
      <span className={styles.tips}>
        <Trans
          i18nKey="com.affine.settings.workspace.license.activate-modal.tips"
          components={{
            1: (
              <a
                href="https://affine.pro/pricing/?type=selfhost#table"
                target="_blank"
                rel="noreferrer"
                style={{ color: cssVarV2('text/link') }}
              />
            ),
          }}
        />
      </span>
    </ConfirmModal>
  );
};
