import { resolve } from 'node:path';
import { Readable } from 'node:stream';

import test from 'ava';
import type { Response } from 'express';
import Sinon from 'sinon';

import { type Config, URLHelper, UserAvatarNotFound } from '../../../base';
import type { Models } from '../../../models';
import { ServerConfigHandle } from '../../../native';
import type { CurrentUser } from '../../auth/session';
import { StorageRuntimeProvider } from '../../storage-runtime';
import { UserAvatarController } from '../../user/controller';
import { UserResolver } from '../../user/resolver';
import { AvatarStorage } from '../wrappers/avatar';

const owner = 'user-1';
const key = 'user-1-avatar-100';
const localPath = '/api/avatars/';
const cdnPath = 'https://cdn.example.test/images/avatars/';

function setup(publicPath = localPath) {
  const config = {
    server: {
      externalUrl: 'https://app.example.test',
      hosts: ['alternate.example.test'],
      https: true,
    },
    storages: { avatar: { publicPath } },
  } as Config;
  const runtime = Sinon.createStubInstance(StorageRuntimeProvider);
  runtime.isLocalStorage.returns(true);
  return {
    runtime,
    storage: new AvatarStorage(config, new URLHelper(config), runtime),
  };
}

for (const [description, publicPath, url, expected] of [
  ['site', localPath, `https://app.example.test${localPath}${key}`, true],
  ['CDN', cdnPath, cdnPath + key, true],
  [
    'alternate site',
    localPath,
    `https://alternate.example.test${localPath}${key}`,
    true,
  ],
  [
    'OAuth origin',
    localPath,
    `https://avatars.githubusercontent.com${localPath}${key}`,
    false,
  ],
  [
    'another user',
    localPath,
    `https://app.example.test${localPath}user-2-avatar-100`,
    false,
  ],
  [
    'similar path',
    localPath,
    `https://app.example.test/api/avatars-other/${key}`,
    false,
  ],
  [
    'dot segments',
    localPath,
    `https://app.example.test${localPath}nested/../${key}`,
    false,
  ],
  [
    'encoded dot segments',
    localPath,
    `https://app.example.test${localPath}nested/%2e%2e/${key}`,
    false,
  ],
  [
    'nested path',
    localPath,
    `https://app.example.test${localPath}nested/${key}`,
    false,
  ],
  [
    'legacy key',
    localPath,
    `https://app.example.test${localPath}user-1.png`,
    false,
  ],
] as const) {
  test(`avatar deletion checks the owner and URL for ${description}`, async t => {
    const { storage, runtime } = setup(publicPath);
    await storage.deleteOwned(owner, url);
    t.deepEqual(runtime.deleteObject.args, expected ? [['avatar', key]] : []);
  });
}

test('account deletion deletes the avatar owned by the account in the event', async t => {
  const { storage, runtime } = setup();
  const avatarUrl = `https://app.example.test${localPath}${key}`;
  await storage.onUserDeleted({
    id: 'user-2',
    avatarUrl,
  } as Events['user.deleted']);
  t.false(runtime.deleteObject.called);
  await storage.onUserDeleted({
    id: owner,
    avatarUrl,
  } as Events['user.deleted']);
  t.deepEqual(runtime.deleteObject.args, [['avatar', key]]);
});

for (const [description, oldUrl] of [
  ['OAuth avatar', 'https://lh3.googleusercontent.com/example'],
  [
    'same key on an alternate host',
    `https://alternate.example.test${localPath}${key}`,
  ],
] as const) {
  test(`upload replaces a ${description} without deleting an object`, async t => {
    const { storage, runtime } = setup();
    const updateProfile = Sinon.stub().resolves();
    const resolver = new UserResolver(storage, {
      user: { updateProfile },
    } as unknown as Models);
    const now = Sinon.stub(Date, 'now').returns(100);
    t.teardown(() => now.restore());
    const png = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII',
      'base64'
    );

    await resolver.uploadAvatar(
      { id: owner, avatarUrl: oldUrl } as CurrentUser,
      {
        filename: 'example.png',
        mimetype: 'image/png',
        encoding: '7bit',
        createReadStream: () => Readable.from([png]),
      }
    );
    t.true(runtime.putObject.calledOnce);
    const [scope, uploadedKey, bytes, metadata] =
      runtime.putObject.firstCall.args;
    t.deepEqual(
      [scope, uploadedKey, metadata],
      ['avatar', key, { contentType: 'image/webp' }]
    );
    t.true(Buffer.isBuffer(bytes));
    t.deepEqual(updateProfile.args, [
      [owner, { avatarUrl: `https://app.example.test${localPath}${key}` }],
    ]);
    t.false(runtime.deleteObject.called);
  });
}

test('owned avatar deletion propagates storage failures', async t => {
  const { storage, runtime } = setup();
  const failure = new Error('Storage unavailable');
  runtime.deleteObject.rejects(failure);
  t.is(
    await t.throwsAsync(
      storage.deleteOwned(owner, `https://app.example.test${localPath}${key}`)
    ),
    failure
  );
  t.deepEqual(runtime.deleteObject.args, [['avatar', key]]);
});

test('avatar GET maps a native invalid object key to not found and preserves storage errors', async t => {
  const { storage, runtime } = setup();
  const productionRuntime = new StorageRuntimeProvider(
    new ServerConfigHandle(
      resolve(env.projectRoot, '../../../.docker/selfhost/config.json.example')
    )
  );
  t.teardown(() => productionRuntime.stop());
  runtime.getObject.callsFake(
    productionRuntime.getObject.bind(productionRuntime)
  );
  const invalidKey = 'avatar%invalid';
  await t.throwsAsync(storage.get(invalidKey), {
    message:
      '[affine-runtime:object_storage_error] ObjectStorage invalid input: invalid object key',
  });
  const controller = new UserAvatarController(storage);
  await t.throwsAsync(controller.getAvatar({} as Response, invalidKey), {
    instanceOf: UserAvatarNotFound,
  });
  const failure = new Error('Storage unavailable');
  runtime.getObject.rejects(failure);
  t.is(await t.throwsAsync(controller.getAvatar({} as Response, key)), failure);
});
