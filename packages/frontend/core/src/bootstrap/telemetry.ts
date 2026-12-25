import { sentry, tracker } from '@affine/track';
import { APP_SETTINGS_STORAGE_KEY } from '@toeverything/infra/atom';

function hasTelemetryConsent() {
  try {
    const settings = globalThis.localStorage?.getItem(APP_SETTINGS_STORAGE_KEY);
    return !!settings && JSON.parse(settings)?.enableTelemetry === true;
  } catch {
    return false;
  }
}

const enabled = hasTelemetryConsent();
if (!enabled) tracker.opt_out_tracking();
tracker.init();
sentry.init(enabled);
