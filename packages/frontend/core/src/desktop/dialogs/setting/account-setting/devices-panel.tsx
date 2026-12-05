import { Button, Loading, notify } from '@affine/component';
import { SettingRow } from '@affine/component/setting-components';
import { i18nTime, useI18n } from '@affine/i18n';
import { useService } from '@toeverything/infra';
import { useCallback, useEffect, useState } from 'react';

import { AuthService, type DeviceAuthSession } from '../../../../modules/cloud';
import * as styles from './devices-panel.css';

const platformNames: Partial<Record<DeviceAuthSession['platform'], string>> = {
  ios: 'iOS',
  android: 'Android',
};

export const DevicesPanel = () => {
  const t = useI18n();
  const auth = useService(AuthService);
  const [sessions, setSessions] = useState<DeviceAuthSession[]>([]);
  const [loading, setLoading] = useState(true);

  const reload = useCallback(async () => {
    setLoading(true);
    try {
      setSessions(await auth.listDeviceSessions());
    } catch (error) {
      notify.error({
        title: t['com.affine.settings.devices.load-failed'](),
        message: String(error),
      });
    } finally {
      setLoading(false);
    }
  }, [auth, t]);

  useEffect(() => {
    reload().catch(error => {
      notify.error({
        title: t['com.affine.settings.devices.load-failed'](),
        message: String(error),
      });
    });
  }, [reload, t]);

  const revoke = useCallback(
    async (session: DeviceAuthSession) => {
      if (
        !window.confirm(
          t['com.affine.settings.devices.confirm']({
            device: session.deviceName ?? session.platform,
          })
        )
      ) {
        return;
      }
      try {
        await auth.revokeDeviceSession(session.id, session.current);
        if (!session.current) await reload();
      } catch (error) {
        notify.error({
          title: t['com.affine.settings.devices.sign-out-failed'](),
          message: String(error),
        });
      }
    },
    [auth, reload, t]
  );

  const revokeAll = useCallback(async () => {
    if (!window.confirm(t['com.affine.settings.devices.confirm-all']())) return;
    try {
      await auth.revokeAllDeviceSessions();
    } catch (error) {
      notify.error({
        title: t['com.affine.settings.devices.sign-out-all-failed'](),
        message: String(error),
      });
    }
  }, [auth, t]);

  return (
    <SettingRow
      name={t['com.affine.settings.devices.title']()}
      desc={t['com.affine.settings.devices.description']()}
      spreadCol={false}
    >
      {loading && sessions.length === 0 ? (
        <div className={styles.loading}>
          <Loading size={20} />
        </div>
      ) : (
        <div className={styles.list}>
          {sessions.map(session => {
            const platform = platformNames[session.platform];
            return (
              <div key={session.id} className={styles.row}>
                <div className={styles.details}>
                  <div className={styles.name}>
                    <span className={styles.nameText}>
                      {session.deviceName ?? session.platform}
                    </span>
                    {session.current ? (
                      <span className={styles.currentBadge}>
                        {t['com.affine.settings.devices.current']()}
                      </span>
                    ) : null}
                  </div>
                  <div className={styles.meta}>
                    {platform ? <span>{platform}</span> : null}
                    {session.appVersion ? (
                      <span>{session.appVersion}</span>
                    ) : null}
                    <span>
                      {t['com.affine.settings.devices.last-used']({
                        time: i18nTime(session.lastSeenAt, {
                          absolute: { accuracy: 'minute' },
                        }),
                      })}
                    </span>
                  </div>
                </div>
                <Button onClick={() => void revoke(session)}>
                  {t['com.affine.settings.devices.sign-out']()}
                </Button>
              </div>
            );
          })}
          {sessions.length > 1 ? (
            <div className={styles.footer}>
              <Button variant="error" onClick={() => void revokeAll()}>
                {t['com.affine.settings.devices.sign-out-all']()}
              </Button>
            </div>
          ) : null}
        </div>
      )}
    </SettingRow>
  );
};
