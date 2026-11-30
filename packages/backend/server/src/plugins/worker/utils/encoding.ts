import { HTMLRewriter } from 'htmlrewriter';

import type { LinkPreviewResponse } from '../types';

export async function decodeWithCharset(
  response: Response,
  res: LinkPreviewResponse
): Promise<Response> {
  const readCharset = (contentType: string | null) =>
    contentType?.match(/charset\s*=\s*["']?([^;\s"']+)/i)?.[1];
  let charset = readCharset(response.headers.get('content-type'));
  const rewriter = new HTMLRewriter().on('meta', {
    element(element) {
      if (charset) return;
      charset = element.getAttribute('charset') || undefined;
      if (
        !charset &&
        element.getAttribute('http-equiv')?.toLowerCase() === 'content-type'
      ) {
        charset = readCharset(element.getAttribute('content'));
      }
    },
  });
  const body = await rewriter.transform(response).arrayBuffer();

  try {
    if (charset) {
      const decoder = new TextDecoder(charset);
      res.charset = decoder.encoding;
      return new Response(decoder.decode(body), response);
    }
  } catch {}

  return new Response(body, response);
}
