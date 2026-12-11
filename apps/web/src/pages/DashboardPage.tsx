import React, { useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  CheckCircle2,
  Inbox,
  Lock,
  LogOut,
  MessageSquare,
  RotateCcw,
  Send,
  Settings,
  Users,
} from 'lucide-react';
import { apiFetch, clearAuthHeaders, connectWs } from '../api';

interface Props {
  profile: any;
  onLogout: () => void;
}

export const DashboardPage: React.FC<Props> = ({ profile, onLogout }) => {
  const accountId = profile?.account_id || profile?.accounts?.[0]?.id || 1;
  const [statusFilter, setStatusFilter] = useState<'open' | 'resolved' | 'pending' | 'all'>('open');
  const [conversations, setConversations] = useState<any[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [messages, setMessages] = useState<any[]>([]);
  const [replyText, setReplyText] = useState('');
  const [isPrivate, setIsPrivate] = useState(false);
  const [sending, setSending] = useState(false);

  const loadConversations = async () => {
    const res = await apiFetch<any>(
      `/api/v1/accounts/${accountId}/conversations?status=${statusFilter}`
    );
    const list = res?.data?.payload || res?.payload || [];
    setConversations(list);
    if (list.length > 0 && selectedId === null) {
      setSelectedId(list[0].id);
    }
  };

  const loadMessages = async (convId: number) => {
    const res = await apiFetch<any>(
      `/api/v1/accounts/${accountId}/conversations/${convId}/messages`
    );
    setMessages(res?.payload || res?.data?.payload || []);
  };

  useEffect(() => {
    loadConversations();
  }, [statusFilter, accountId]);

  useEffect(() => {
    if (selectedId !== null) {
      loadMessages(selectedId);
    }
  }, [selectedId]);

  useEffect(() => {
    if (!profile?.pubsub_token) return;
    const ws = connectWs(profile.pubsub_token, (msg) => {
      if (msg.event === 'message.created' || msg.event === 'conversation.created' || msg.event === 'conversation.status_changed') {
        loadConversations();
        if (selectedId !== null) loadMessages(selectedId);
      }
    });
    return () => ws.close();
  }, [profile?.pubsub_token, selectedId]);

  const selectedConv = useMemo(
    () => conversations.find((c) => c.id === selectedId) || null,
    [conversations, selectedId]
  );

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!replyText.trim() || selectedId === null) return;
    setSending(true);
    try {
      await apiFetch(`/api/v1/accounts/${accountId}/conversations/${selectedId}/messages`, {
        method: 'POST',
        body: JSON.stringify({
          content: replyText.trim(),
          message_type: 'outgoing',
          private: isPrivate,
        }),
      });
      setReplyText('');
      loadMessages(selectedId);
      loadConversations();
    } finally {
      setSending(false);
    }
  };

  const handleToggleStatus = async () => {
    if (!selectedConv) return;
    await apiFetch(
      `/api/v1/accounts/${accountId}/conversations/${selectedConv.id}/toggle_status`,
      { method: 'POST', body: JSON.stringify({}) }
    );
    loadConversations();
  };

  return (
    <div className="h-screen flex flex-col bg-slate-950 text-slate-100">
      <header className="h-14 border-b border-slate-800 bg-slate-900/80 px-4 flex items-center justify-between shrink-0">
        <div className="flex items-center gap-3">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-indigo-500/15 text-indigo-400">
            <MessageSquare className="h-5 w-5" />
          </div>
          <span className="font-bold text-lg text-white">Ferrum</span>
          <span className="text-xs text-slate-400 hidden sm:inline">
            {profile?.accounts?.[0]?.name || 'Workspace'}
          </span>
        </div>

        <div className="flex items-center gap-2">
          <Link
            to="/contacts"
            className="flex items-center gap-1.5 rounded-lg border border-slate-800 bg-slate-950 px-3 py-1.5 text-xs text-slate-300 hover:text-white"
          >
            <Users className="h-3.5 w-3.5" /> Contacts
          </Link>
          <Link
            to="/settings"
            className="flex items-center gap-1.5 rounded-lg border border-slate-800 bg-slate-950 px-3 py-1.5 text-xs text-slate-300 hover:text-white"
          >
            <Settings className="h-3.5 w-3.5" /> Settings
          </Link>
          <button
            onClick={async () => {
              try {
                await apiFetch('/auth/sign_out', { method: 'DELETE' });
              } catch {
                // ignore
              }
              clearAuthHeaders();
              onLogout();
            }}
            className="rounded-lg border border-slate-800 bg-slate-950 p-1.5 text-slate-400 hover:text-rose-400"
            title="Sign Out"
          >
            <LogOut className="h-4 w-4" />
          </button>
        </div>
      </header>

      <div className="flex-1 flex overflow-hidden">
        {/* Conversation List */}
        <aside className="w-80 xl:w-96 border-r border-slate-800 bg-slate-900/40 flex flex-col shrink-0">
          <div className="p-3 border-b border-slate-800 flex gap-1 text-xs">
            {(['open', 'resolved', 'pending', 'all'] as const).map((st) => (
              <button
                key={st}
                onClick={() => setStatusFilter(st)}
                className={`flex-1 py-1.5 rounded-lg capitalize font-medium ${
                  statusFilter === st
                    ? 'bg-indigo-500 text-white'
                    : 'text-slate-400 hover:bg-slate-800'
                }`}
              >
                {st}
              </button>
            ))}
          </div>

          <div className="flex-1 overflow-y-auto divide-y divide-slate-800/60">
            {conversations.length === 0 ? (
              <div className="p-8 text-center text-xs text-slate-500">
                <Inbox className="h-8 w-8 mx-auto mb-2 text-slate-700" />
                No {statusFilter} conversations.
              </div>
            ) : (
              conversations.map((c) => {
                const contactName = c.meta?.sender?.name || `Contact #${c.contact_id}`;
                const lastMsg = c.messages?.[c.messages.length - 1]?.content || 'No messages yet';
                return (
                  <button
                    key={c.id}
                    onClick={() => setSelectedId(c.id)}
                    className={`w-full text-left px-4 py-3 hover:bg-slate-800/40 transition-colors ${
                      selectedId === c.id ? 'bg-slate-800/70 border-l-2 border-indigo-400' : ''
                    }`}
                  >
                    <div className="flex items-center justify-between mb-1">
                      <span className="font-semibold text-sm text-white truncate">
                        {contactName}
                      </span>
                      <span className="text-[10px] uppercase font-bold px-2 py-0.5 rounded-full bg-slate-800 text-slate-300">
                        #{c.id}
                      </span>
                    </div>
                    <p className="text-xs text-slate-400 truncate">{lastMsg}</p>
                  </button>
                );
              })
            )}
          </div>
        </aside>

        {/* Thread */}
        <main className="flex-1 flex flex-col bg-slate-950">
          {!selectedConv ? (
            <div className="flex-1 flex flex-col items-center justify-center text-slate-500 text-sm">
              <MessageSquare className="h-10 w-10 text-slate-800 mb-2" />
              Select a conversation to reply
            </div>
          ) : (
            <>
              <div className="h-14 border-b border-slate-800 px-5 flex items-center justify-between">
                <div>
                  <div className="font-semibold text-sm text-white">
                    {selectedConv.meta?.sender?.name || `Conversation #${selectedConv.id}`}
                  </div>
                  <div className="text-xs text-slate-400">
                    Status: <span className="capitalize">{selectedConv.status}</span>
                  </div>
                </div>
                <button
                  onClick={handleToggleStatus}
                  className="flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-900 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-800"
                >
                  {selectedConv.status === 'resolved' ? (
                    <>
                      <RotateCcw className="h-3.5 w-3.5" /> Reopen
                    </>
                  ) : (
                    <>
                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" /> Resolve
                    </>
                  )}
                </button>
              </div>

              <div className="flex-1 overflow-y-auto p-5 space-y-3">
                {messages.map((m) => {
                  const isOut = m.message_type === 1 || m.message_type === 'outgoing';
                  const priv = Boolean(m.private);
                  return (
                    <div
                      key={m.id}
                      className={`flex ${isOut ? 'justify-end' : 'justify-start'}`}
                    >
                      <div
                        className={`max-w-lg rounded-2xl px-4 py-2.5 text-sm ${
                          priv
                            ? 'bg-amber-500/15 border border-amber-500/40 text-amber-200'
                            : isOut
                            ? 'bg-indigo-600 text-white'
                            : 'bg-slate-800 text-slate-100'
                        }`}
                      >
                        {priv && (
                          <div className="flex items-center gap-1 text-[10px] uppercase font-bold text-amber-400 mb-1">
                            <Lock className="h-3 w-3" /> Private Note
                          </div>
                        )}
                        <div className="whitespace-pre-wrap">{m.content}</div>
                      </div>
                    </div>
                  );
                })}
              </div>

              <form onSubmit={handleSend} className="border-t border-slate-800 p-4 space-y-2 bg-slate-900/40">
                <div className="flex items-center gap-3 text-xs">
                  <label className="flex items-center gap-1.5 text-slate-400 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={isPrivate}
                      onChange={(e) => setIsPrivate(e.target.checked)}
                      className="rounded border-slate-600 bg-slate-950 text-amber-500"
                    />
                    Private Note
                  </label>
                </div>
                <div className="flex gap-2">
                  <input
                    type="text"
                    value={replyText}
                    onChange={(e) => setReplyText(e.target.value)}
                    placeholder={isPrivate ? 'Write an internal note...' : 'Reply to customer...'}
                    className="flex-1 rounded-xl border border-slate-700 bg-slate-950 px-4 py-2.5 text-sm text-white focus:border-indigo-500 focus:outline-none"
                  />
                  <button
                    type="submit"
                    disabled={sending}
                    className="flex items-center gap-1.5 rounded-xl bg-indigo-500 px-5 py-2.5 text-sm font-semibold text-white hover:bg-indigo-400 disabled:opacity-50"
                  >
                    <Send className="h-4 w-4" /> Send
                  </button>
                </div>
              </form>
            </>
          )}
        </main>
      </div>
    </div>
  );
};
