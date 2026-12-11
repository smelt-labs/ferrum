const AUTH_KEY = 'ferrum_auth';

export interface AuthHeaders {
  'access-token': string;
  client: string;
  uid: string;
}

export function getAuthHeaders(): AuthHeaders | null {
  try {
    const raw = localStorage.getItem(AUTH_KEY);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

export function setAuthHeaders(h: AuthHeaders) {
  localStorage.setItem(AUTH_KEY, JSON.stringify(h));
}

export function clearAuthHeaders() {
  localStorage.removeItem(AUTH_KEY);
}

export async function apiFetch<T = any>(path: string, options: RequestInit = {}): Promise<T> {
  const auth = getAuthHeaders();
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    ...(options.headers as Record<string, string> | undefined),
  };
  if (auth) {
    headers['access-token'] = auth['access-token'];
    headers['client'] = auth.client;
    headers['uid'] = auth.uid;
  }

  const res = await fetch(path, { ...options, headers });

  // Capture Devise token headers on sign_in / setup
  const at = res.headers.get('access-token');
  const cl = res.headers.get('client');
  const uid = res.headers.get('uid');
  if (at && cl && uid) {
    setAuthHeaders({ 'access-token': at, client: cl, uid });
  }

  const data = await res.json().catch(() => ({}));
  if (!res.ok || data.ok === false) {
    throw new Error(data.error || data.message || `Request failed (${res.status})`);
  }
  return data as T;
}

export function connectWs(pubsubToken: string, onEvent: (msg: any) => void): WebSocket {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(`${proto}//${window.location.host}/ws?pubsub_token=${encodeURIComponent(pubsubToken)}`);
  ws.onmessage = (ev) => {
    try {
      onEvent(JSON.parse(ev.data));
    } catch {
      // ignore
    }
  };
  return ws;
}
