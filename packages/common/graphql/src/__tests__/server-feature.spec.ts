import { describe, expect, test } from 'vitest';

import { ServerDeploymentType, ServerFeature } from '../schema';
import {
  isFreeSelfhostedOss,
  SelfhostedEditionFeature,
} from '../server-feature';

describe('isFreeSelfhostedOss', () => {
  const cases: Array<{
    name: string;
    config: Parameters<typeof isFreeSelfhostedOss>[0];
    expected: boolean;
  }> = [
    {
      name: 'returns true for Selfhosted with SelfhostedOss',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [ServerFeature.OAuth, SelfhostedEditionFeature.SelfhostedOss],
      },
      expected: true,
    },
    {
      name: 'returns false for Selfhosted with SelfhostedPro',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [SelfhostedEditionFeature.SelfhostedPro],
      },
      expected: false,
    },
    {
      name: 'returns false when both SelfhostedOss and SelfhostedPro are present',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [
          SelfhostedEditionFeature.SelfhostedOss,
          SelfhostedEditionFeature.SelfhostedPro,
        ],
      },
      expected: false,
    },
    {
      name: 'returns false for legacy 0.27.5 Selfhosted without edition flags',
      config: {
        type: ServerDeploymentType.Selfhosted,
        features: [ServerFeature.OAuth, ServerFeature.Comment],
      },
      expected: false,
    },
    {
      name: 'returns false for Cloud even if SelfhostedOss appears in features',
      config: {
        type: ServerDeploymentType.Affine,
        features: [SelfhostedEditionFeature.SelfhostedOss],
      },
      expected: false,
    },
    {
      name: 'returns false for null or missing features',
      config: null,
      expected: false,
    },
  ];

  for (const { name, config, expected } of cases) {
    test(name, () => {
      expect(isFreeSelfhostedOss(config)).toBe(expected);
    });
  }
});
