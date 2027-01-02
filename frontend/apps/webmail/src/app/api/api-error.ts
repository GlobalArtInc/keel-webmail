import { Code } from './contracts.generated';

export type ErrorCode = Code | 'network';

export class ApiError extends Error {
  constructor(
    readonly code: ErrorCode,
    readonly retryAfter: number | null = null,
    readonly recipients: string[] = [],
  ) {
    super(code);
  }
}

export function codeOf(error: unknown): ErrorCode {
  return error instanceof ApiError ? error.code : 'internal';
}
