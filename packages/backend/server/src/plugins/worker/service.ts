import { Injectable } from '@nestjs/common';

import {
  buildCorsAllowedOrigins,
  Config,
  OnEvent,
  URLHelper,
} from '../../base';
import { normalizeAllowedOrigin, OriginRules } from './utils';

@Injectable()
export class WorkerService {
  allowedOrigins: OriginRules;

  constructor(
    private readonly config: Config,
    private readonly url: URLHelper
  ) {
    this.allowedOrigins = [...buildCorsAllowedOrigins(this.url)];
  }

  @OnEvent('config.init')
  onConfigInit() {
    this.allowedOrigins = Array.from(
      new Set([
        ...this.config.worker.allowedOrigin
          .map(u => normalizeAllowedOrigin(u))
          .filter((v): v is string => !!v),
        ...buildCorsAllowedOrigins(this.url),
      ])
    );
  }

  @OnEvent('config.changed')
  onConfigChanged(event: Events['config.changed']) {
    if ('worker' in event.updates) {
      this.onConfigInit();
    }
  }
}
