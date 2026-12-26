import ava from 'ava';
import type { Response } from 'express';
import Sinon from 'sinon';

import { InternalServerError } from '../../base';
import { BackendRuntimeProvider } from '../../core/backend-runtime';
import { BackendRuntimeError } from '../../core/backend-runtime/operations';
import { LegacyLicenseController } from '../../plugins/payment/license-controller';

const placeholder = 'test-license-placeholder';
const generation = '00000000-0000-4000-8000-000000000001';

const healthCases = [
  ['missing license and header', undefined, 'license_not_found', 404],
  [
    'missing license with malformed header',
    'malformed',
    'license_not_found',
    404,
  ],
  ['missing license with UUID header', generation, 'license_not_found', 404],
  [
    'active license with missing header',
    undefined,
    'invalid_validate_key',
    400,
  ],
  [
    'active license with malformed header',
    'malformed',
    'invalid_validate_key',
    400,
  ],
  ['active license with wrong UUID', generation, 'invalid_validate_key', 400],
  ['upgraded license', generation, 'license_protocol_upgraded', 400],
  ['expired or canceled license', generation, 'license_expired', 404],
  ['database failure', generation, 'database_error', 500],
  ['payment lock contention', generation, 'payment_busy', 500],
] as const;

for (const [label, header, code, status] of healthCases) {
  ava(`legacy license health: ${label}`, async t => {
    const runtime = Sinon.createStubInstance(BackendRuntimeProvider);
    const command = runtime.executePaymentCommandV1 as Sinon.SinonStub;
    command.rejects(new BackendRuntimeError(code, code));
    const controller = new LegacyLicenseController(runtime);

    const error = await t.throwsAsync(
      controller.health({} as Response, placeholder, header)
    );
    t.like(error, { status });
    if (status === 500) {
      t.true(error instanceof InternalServerError);
      t.like(error, { name: 'internal_server_error' });
    }
    t.deepEqual(command.firstCall.args, [
      {
        action: 'check_legacy_license_health',
        licenseKey: placeholder,
        validateKey: header ?? '',
      },
    ]);
  });
}

ava(
  'legacy license health returns the active license and generation',
  async t => {
    const runtime = Sinon.createStubInstance(BackendRuntimeProvider);
    const command = runtime.executePaymentCommandV1 as Sinon.SinonStub;
    const license = {
      plan: 'selfhostedteam',
      recurring: 'yearly',
      quantity: 5,
      endAt: 2_000_000_000_000,
    };
    command.resolves({ validateKey: generation, license });
    const response = {
      status: Sinon.stub().returnsThis(),
      header: Sinon.stub().returnsThis(),
      json: Sinon.stub(),
    };
    const controller = new LegacyLicenseController(runtime);

    await controller.health(
      response as unknown as Response,
      placeholder,
      generation
    );
    t.deepEqual(response.status.firstCall.args, [200]);
    t.deepEqual(response.header.firstCall.args, [
      'x-next-validate-key',
      generation,
    ]);
    t.deepEqual(response.json.firstCall.args, [license]);
  }
);

const mutationCases = [
  ['activate', 'license_not_found', 400],
  ['activate', 'invalid license', 400],
  ['activate', 'payment_busy', 400],
  ['deactivate', 'license_not_found', 404],
  ['deactivate', 'invalid license', 400],
  ['deactivate', 'license_protocol_upgraded', 400],
  ['deactivate', 'payment_busy', 500],
] as const;

for (const [action, message, status] of mutationCases) {
  ava(`legacy license ${action}: ${message}`, async t => {
    const runtime = Sinon.createStubInstance(BackendRuntimeProvider);
    const command = runtime.executePaymentCommandV1 as Sinon.SinonStub;
    command.rejects(new Error(message));
    const controller = new LegacyLicenseController(runtime);
    const error = await t.throwsAsync(
      action === 'activate'
        ? controller.activate({} as Response, placeholder)
        : controller.deactivate(placeholder)
    );
    t.like(error, { status });
  });
}
