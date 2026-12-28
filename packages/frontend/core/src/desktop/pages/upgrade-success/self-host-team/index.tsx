import { Button, IconButton, Loading, notify } from '@affine/component';
import { AuthPageContainer } from '@affine/component/auth-components';
import { SelfhostGenerateLicenseService } from '@affine/core/modules/cloud';
import { OpenInAppService } from '@affine/core/modules/open-in-app';
import { copyTextToClipboard } from '@affine/core/utils/clipboard';
import { Trans, useI18n } from '@affine/i18n';
import { CopyIcon } from '@blocksuite/icons/rc';
import { useLiveData, useService } from '@toeverything/infra';
import { useCallback, useEffect } from 'react';
import { useSearchParams } from 'react-router-dom';

import { PageNotFound } from '../../404';
import * as styles from './styles.css';

export const PRO_IMAGE_REF = 'ghcr.io/toeverything/affine-pro:stable';
const SUPPORT_MAILTO = 'mailto:support@toeverything.info';

/**
 * /upgrade-success/self-hosted-team page
 *
 * only on web
 */
export const Component = () => {
  const t = useI18n();
  const [params] = useSearchParams();
  const sessionId = params.get('session_id');
  const selfhostGenerateLicenseService = useService(
    SelfhostGenerateLicenseService
  );
  const isMutating = useLiveData(selfhostGenerateLicenseService.isLoading$);
  const key = useLiveData(selfhostGenerateLicenseService.licenseKey$);
  const error = useLiveData(selfhostGenerateLicenseService.error$);

  useEffect(() => {
    if (isMutating || error) {
      return;
    }
    if (sessionId && !key) {
      selfhostGenerateLicenseService.generateLicenseKey(sessionId);
    }
  }, [error, isMutating, key, selfhostGenerateLicenseService, sessionId]);

  if (!sessionId) {
    return <PageNotFound noPermission />;
  }
  if (isMutating || key) {
    return <Success licenseKey={key} />;
  } else {
    return (
      <AuthPageContainer
        title={t['com.affine.payment.license-success.generate-failed']()}
        subtitle={error?.message}
      ></AuthPageContainer>
    );
  }
};

const Success = ({ licenseKey }: { licenseKey: string | null }) => {
  const t = useI18n();
  const openInAppService = useService(OpenInAppService);

  const openAFFiNE = useCallback(() => {
    openInAppService.showOpenInAppPage();
  }, [openInAppService]);

  const onCopyKey = useCallback(() => {
    if (!licenseKey) {
      notify.error({
        title: t['com.affine.payment.license-success.copy-failed'](),
      });
      return;
    }
    copyTextToClipboard(licenseKey)
      .then(success => {
        if (success) {
          notify.success({
            title: t['com.affine.payment.license-success.copy'](),
          });
        }
      })
      .catch(err => {
        console.error(err);
        notify.error({
          title: t['com.affine.payment.license-success.copy-failed'](),
        });
      });
  }, [licenseKey, t]);

  const onCopyImage = useCallback(() => {
    copyTextToClipboard(PRO_IMAGE_REF)
      .then(success => {
        if (success) {
          notify.success({
            title: t['com.affine.payment.license-success.copy-image'](),
          });
        }
      })
      .catch(err => {
        console.error(err);
        notify.error({
          title: t['com.affine.payment.license-success.copy-failed'](),
        });
      });
  }, [t]);

  const subtitle = (
    <span className={styles.leftContentText}>
      <span>{t['com.affine.payment.license-success.text-1']()}</span>
      <span>
        <Trans
          i18nKey={'com.affine.payment.license-success.text-2'}
          components={{
            1: <a href={SUPPORT_MAILTO} className={styles.mail} />,
          }}
        />
      </span>
    </span>
  );

  return (
    <div className={styles.pageScrollRoot}>
      <AuthPageContainer
        title={t['com.affine.payment.license-success.title']()}
        subtitle={subtitle}
      >
        <div className={styles.content}>
          <div className={styles.licenseKeyContainer}>
            {licenseKey ? (
              <span className={styles.licenseKeyText}>{licenseKey}</span>
            ) : (
              <Loading />
            )}
            <IconButton
              icon={<CopyIcon />}
              className={styles.icon}
              size="20"
              disabled={!licenseKey}
              aria-label={t['Copy']()}
              tooltip={t['Copy']()}
              onClick={onCopyKey}
            />
          </div>

          <div className={styles.deliverySection}>
            <h3 className={styles.deliveryHeading}>
              {t['com.affine.payment.license-success.delivery.title']()}
            </h3>

            <section
              className={styles.pathCard}
              aria-label={t[
                'com.affine.payment.license-success.path-a.title'
              ]()}
            >
              <h4 className={styles.pathTitle}>
                {t['com.affine.payment.license-success.path-a.title']()}
              </h4>
              <p className={styles.pathDesc}>
                {t['com.affine.payment.license-success.path-a.image-desc']()}
              </p>
              <div className={styles.codeRow}>
                <code className={styles.codeText}>{PRO_IMAGE_REF}</code>
                <IconButton
                  icon={<CopyIcon />}
                  className={styles.icon}
                  size="20"
                  aria-label={t[
                    'com.affine.payment.license-success.copy-image-tooltip'
                  ]()}
                  tooltip={t[
                    'com.affine.payment.license-success.copy-image-tooltip'
                  ]()}
                  onClick={onCopyImage}
                />
              </div>
              <p className={styles.pathDesc}>
                {t['com.affine.payment.license-success.path-a.activate-desc']()}
              </p>
            </section>

            <section
              className={styles.pathCard}
              aria-label={t[
                'com.affine.payment.license-success.path-b.title'
              ]()}
            >
              <h4 className={styles.pathTitle}>
                {t['com.affine.payment.license-success.path-b.title']()}
              </h4>
              <p className={styles.pathDesc}>
                <Trans
                  i18nKey={'com.affine.payment.license-success.path-b.desc'}
                  components={{
                    1: <a href={SUPPORT_MAILTO} className={styles.mail} />,
                  }}
                />
              </p>
              <ul className={styles.requirementList}>
                <li>
                  {t[
                    'com.affine.payment.license-success.path-b.req-order-key'
                  ]()}
                </li>
                <li>
                  {t['com.affine.payment.license-success.path-b.req-org']()}
                </li>
                <li>
                  {t['com.affine.payment.license-success.path-b.req-version']()}
                </li>
                <li>
                  {t['com.affine.payment.license-success.path-b.req-arch']()}
                </li>
              </ul>
              <p className={styles.exclusiveNote}>
                {t[
                  'com.affine.payment.license-success.path-b.exclusive-note'
                ]()}
              </p>
            </section>
          </div>

          <div>
            <Button variant="primary" size="extraLarge" onClick={openAFFiNE}>
              {t['com.affine.payment.license-success.open-affine']()}
            </Button>
          </div>
        </div>
      </AuthPageContainer>
    </div>
  );
};
