import { Switch } from '@affine/component';
import { useAppSettingHelper } from '@affine/core/components/hooks/affine/use-app-setting-helper';
import { useI18n } from '@affine/i18n';
import { useCallback } from 'react';

import { SettingGroup } from '../group';
import { RowLayout } from '../row.layout';

export const OthersGroup = () => {
  const t = useI18n();
  const { appSettings, updateSettings } = useAppSettingHelper();
  const onSwitchTelemetry = useCallback(
    (checked: boolean) => {
      updateSettings('telemetryOptIn', checked);
    },
    [updateSettings]
  );

  return (
    <SettingGroup title={t['com.affine.mobile.setting.others.title']()}>
      <RowLayout
        label={t['com.affine.mobile.setting.others.discord']()}
        href="https://discord.com/invite/whd5mjYqVw"
      />
      <RowLayout
        label={t['com.affine.mobile.setting.others.github']()}
        href="https://github.com/toeverything/AFFiNE"
      />

      <RowLayout
        label={t['com.affine.mobile.setting.others.website']()}
        href="https://affine.pro/"
      />

      <RowLayout
        label={t['com.affine.mobile.setting.others.privacy']()}
        href="https://affine.pro/privacy"
      />

      <RowLayout
        label={t['com.affine.mobile.setting.others.terms']()}
        href="https://affine.pro/terms"
      />

      <RowLayout
        label={t['com.affine.telemetry.enable']()}
        description={t['com.affine.telemetry.enable.desc']()}
      >
        <Switch
          data-testid="telemetry-switch"
          aria-label={t['com.affine.telemetry.enable']()}
          checked={!!appSettings.telemetryOptIn}
          onChange={onSwitchTelemetry}
        />
      </RowLayout>
    </SettingGroup>
  );
};
