import { cssVarV2 } from '@toeverything/theme/v2';
import { style } from '@vanilla-extract/css';

export const deviceName = style({
  display: 'flex',
  alignItems: 'center',
  gap: 6,
  minWidth: 0,
});

export const deviceNameText = style({
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const currentBadge = style({
  flexShrink: 0,
  padding: '0 6px',
  borderRadius: 4,
  fontSize: 12,
  lineHeight: '18px',
  color: cssVarV2('text/secondary'),
  background: cssVarV2('layer/background/secondary'),
  textTransform: 'capitalize',
});

export const signOutAllLabel = style({
  color: cssVarV2('status/error'),
});
