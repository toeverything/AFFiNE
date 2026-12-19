import { HTMLRewriter } from 'htmlrewriter';

import type { LinkPreviewResponse } from '../types';

const readCharset = (contentType: string | null) =>
  contentType?.match(/charset\s*=\s*["']?([^;\s"']+)/i)?.[1];

const createDecoder = (label: string | null | undefined) => {
  if (!label) return undefined;
  try {
    return new TextDecoder(label);
  } catch {
    return undefined;
  }
};

export async function decodeWithCharset(
  response: Response,
  res: LinkPreviewResponse
): Promise<Response> {
  let decoder = createDecoder(
    readCharset(response.headers.get('content-type'))
  );
  let body: ArrayBuffer;

  if (decoder) {
    body = await response.arrayBuffer();
  } else {
    const rewriter = new HTMLRewriter().on('meta', {
      element(element) {
        if (decoder) return;
        decoder = createDecoder(element.getAttribute('charset'));
        if (
          !decoder &&
          element.getAttribute('http-equiv')?.toLowerCase() === 'content-type'
        ) {
          decoder = createDecoder(readCharset(element.getAttribute('content')));
        }
      },
    });
    body = await rewriter.transform(response).arrayBuffer();
  }

  if (decoder) {
    res.charset = decoder.encoding;
    return new Response(decoder.decode(body), response);
  }

  return new Response(body, response);
}
