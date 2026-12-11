import React, { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { ArrowLeft, ExternalLink, Inbox, Key, Plus, Webhook } from 'lucide-react';
import { apiFetch } from '../api';

interface Props {
  profile: any;
}

export const SettingsPage: React.FC<Props> = ({ profile }) => {
  const accountId = profile?.account_id || profile?.accounts?.[0]?.id || 1;
  const [inboxes, setInboxes] = useState<any[]>([]);
  const [inboxName, setInboxName] = useState('');
  const [webhooks, setWebhooks] = useState<any[]>([]);
  const [whUrl, setWhUrl] = useState('');

  const load = async () => {
    const [iRes, wRes] = await Promise.all([
      apiFetch<any>(`/api/v1/accounts/${accountId}/inboxes`),
      apiFetch<any>(`/api/v1/accounts/${accountId}/webhooks`),
    ]);
    setInboxes(iRes?.payload || []);
    setWebhooks(wRes?.payload || []);
  };

  useEffect(() => {
    load();
  }, [accountId]);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100 p-6">
      <div className="max-w-3xl mx-auto space-y-6">
        <div className="flex items-center justify-between">
          <Link to="/" className="flex items-center gap-1.5 text-sm text-slate-400 hover:text-white">
            <ArrowLeft className="h-4 w-4" /> Back to Inbox
          </Link>
          <h1 className="text-xl font-bold text-white">Settings</h1>
        </div>

        {/* Inboxes */}
        <section className="rounded-2xl border border-slate-800 bg-slate-900/60 p-6 space-y-4">
          <div className="flex items-center gap-2 text-base font-semibold text-white">
            <Inbox className="h-5 w-5 text-indigo-400" /> Inboxes (Web Widget)
          </div>
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              await apiFetch(`/api/v1/accounts/${accountId}/inboxes`, {
                method: 'POST',
                body: JSON.stringify({
                  name: inboxName,
                  channel: { type: 'web_widget', website_url: window.location.origin },
                }),
              });
              setInboxName('');
              load();
            }}
            className="flex gap-2"
          >
            <input
              type="text"
              required
              value={inboxName}
              onChange={(e) => setInboxName(e.target.value)}
              placeholder="New Web Widget inbox name..."
              className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white"
            />
            <button
              type="submit"
              className="flex items-center gap-1 rounded-lg bg-indigo-500 px-4 py-2 text-xs font-semibold text-white"
            >
              <Plus className="h-3.5 w-3.5" /> Create Inbox
            </button>
          </form>
          <div className="divide-y divide-slate-800">
            {inboxes.map((ib) => (
              <div key={ib.id} className="py-3 flex items-center justify-between text-xs">
                <div>
                  <div className="font-medium text-white text-sm">{ib.name}</div>
                  <div className="text-slate-400">{ib.channel_type}</div>
                </div>
                {ib.website_token && (
                  <Link
                    to={`/widget?website_token=${ib.website_token}`}
                    target="_blank"
                    className="flex items-center gap-1 text-indigo-400 hover:underline"
                  >
                    Open Live Widget <ExternalLink className="h-3.5 w-3.5" />
                  </Link>
                )}
              </div>
            ))}
          </div>
        </section>

        {/* Webhooks */}
        <section className="rounded-2xl border border-slate-800 bg-slate-900/60 p-6 space-y-4">
          <div className="flex items-center gap-2 text-base font-semibold text-white">
            <Webhook className="h-5 w-5 text-indigo-400" /> Webhooks
          </div>
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              await apiFetch(`/api/v1/accounts/${accountId}/webhooks`, {
                method: 'POST',
                body: JSON.stringify({
                  url: whUrl,
                  subscriptions: ['conversation_created', 'message_created'],
                }),
              });
              setWhUrl('');
              load();
            }}
            className="flex gap-2"
          >
            <input
              type="url"
              required
              value={whUrl}
              onChange={(e) => setWhUrl(e.target.value)}
              placeholder="https://hooks.example.com/..."
              className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white"
            />
            <button
              type="submit"
              className="rounded-lg bg-indigo-500 px-4 py-2 text-xs font-semibold text-white"
            >
              Add Webhook
            </button>
          </form>
          <div className="divide-y divide-slate-800">
            {webhooks.map((w) => (
              <div key={w.id} className="py-2.5 text-xs text-slate-300">
                {w.url}
              </div>
            ))}
          </div>
        </section>

        {/* API Access Token */}
        <section className="rounded-2xl border border-slate-800 bg-slate-900/60 p-6 space-y-2">
          <div className="flex items-center gap-2 text-base font-semibold text-white">
            <Key className="h-5 w-5 text-indigo-400" /> Personal Access Token
          </div>
          <code className="block rounded-lg bg-slate-950 border border-slate-800 p-3 text-xs text-indigo-300 break-all">
            {profile?.access_token || 'N/A'}
          </code>
        </section>
      </div>
    </div>
  );
};
