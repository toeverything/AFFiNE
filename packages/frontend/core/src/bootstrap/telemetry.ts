import { sentry, tracker } from '@affine/track';
import { APP_SETTINGS_STORAGE_KEY } from '@toeverything/infra/atom';

function hasOptedIn() {
  try {
    const settings = localStorage.getItem(APP_SETTINGS_STORAGE_KEY);
    return !!settings && JSON.parse(settings).telemetryOptIn === true;
  } catch {
    return false;
  }
}

tracker.init();

// NOTE: tracker and sentry stay off until the user turns telemetry on
if (hasOptedIn()) {
  sentry.enable();
  tracker.opt_in_tracking();
}
