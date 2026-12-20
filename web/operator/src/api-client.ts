import { authenticatedRequestInit, authGateForResponse } from "./auth-contract";

export type AuthGate = "login_required" | "bootstrap_required";
export const AUTH_GATE_EVENT = "townlight-auth-gate";

export const STATION_UNREACHABLE_MESSAGE = "The station service did not respond. Check that CivicCast Lite is running, then try again.";
export const STATION_REQUEST_FAILED_MESSAGE = "The station service could not complete this request. Check that CivicCast Lite is running, then try again.";

export class ApiError extends Error {
  status: number;
  code: string | null;

  constructor(status: number, message: string, code: string | null = null) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

export class LatestRequestGate {
  private latestRequest = 0;
  private latestKey: string | null = null;

  begin(key: string): number {
    this.latestKey = key;
    this.latestRequest += 1;
    return this.latestRequest;
  }

  accepts(request: number, key: string): boolean {
    return request === this.latestRequest && key === this.latestKey;
  }

  invalidate(): void {
    this.latestRequest += 1;
    this.latestKey = null;
  }
}

function responseText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

export function apiErrorMessage(status: number, detail: unknown): string {
  const message = responseText(detail);
  if (message) return message;
  return status === 0 || status >= 500 ? STATION_UNREACHABLE_MESSAGE : STATION_REQUEST_FAILED_MESSAGE;
}

function isAbort(problem: unknown): boolean {
  return Boolean(problem && typeof problem === "object" && "name" in problem && (problem as { name?: unknown }).name === "AbortError");
}

export async function apiRequest<T>(path: string, init?: RequestInit): Promise<T> {
  let response: Response;
  try {
    response = await fetch(path, authenticatedRequestInit(init, document.cookie));
  } catch (problem) {
    if (isAbort(problem)) throw problem;
    throw new ApiError(0, STATION_UNREACHABLE_MESSAGE, "station_unreachable");
  }
  const body = await response.json().catch(() => null) as { error?: string | { code?: string; message?: string }; detail?: string; message?: string } | T | null;
  if (!response.ok) {
    const gate = authGateForResponse(path, response.status);
    if (gate) window.dispatchEvent(new CustomEvent<AuthGate>(AUTH_GATE_EVENT, { detail: gate }));
    const errorBody = body && typeof body === "object" ? body as { error?: string | { code?: string; message?: string }; detail?: string; message?: string } : null;
    const nested = errorBody?.error && typeof errorBody.error === "object" ? errorBody.error : null;
    const flatCode = typeof errorBody?.error === "string" ? errorBody.error : null;
    throw new ApiError(response.status, apiErrorMessage(response.status, errorBody?.detail ?? errorBody?.message ?? nested?.message), nested?.code ?? flatCode);
  }
  return body as T;
}
