import { cssVarV2 } from '@toeverything/theme/v2';
import { style } from '@vanilla-extract/css';

export const loading = style({
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'center',
  padding: '16px 0',
});

export const list = style({
  display: 'flex',
  flexDirection: 'column',
  gap: 8,
  marginTop: 12,
});

export const row = style({
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: 16,
  padding: '10px 16px',
  borderRadius: 8,
  border: `1px solid ${cssVarV2.layer.insideBorder.border}`,
  background: cssVarV2.layer.background.primary,
});

export const details = style({
  display: 'flex',
  flexDirection: 'column',
  gap: 2,
  minWidth: 0,
});

export const name = style({
  display: 'flex',
  alignItems: 'center',
  gap: 6,
  minWidth: 0,
  fontSize: 14,
  lineHeight: '22px',
  fontWeight: 500,
  color: cssVarV2.text.primary,
});

export const nameText = style({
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
  fontWeight: 400,
  color: cssVarV2.text.secondary,
  background: cssVarV2.layer.background.secondary,
  textTransform: 'capitalize',
});

export const meta = style({
  display: 'flex',
  flexWrap: 'wrap',
  columnGap: 12,
  fontSize: 12,
  lineHeight: '18px',
  color: cssVarV2.text.secondary,
});

export const footer = style({
  display: 'flex',
  justifyContent: 'flex-end',
  marginTop: 4,
});
