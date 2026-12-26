export class BlobInvalidError extends Error {
  override readonly name = 'BLOB_INVALID';

  get permanent() {
    return !(
      this.message.startsWith('pending reservation:') ||
      this.message === 'Blob reservation changed' ||
      this.message === 'Missing blob reservation'
    );
  }
}
