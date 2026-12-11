import React, { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { ArrowLeft, Plus, Users } from 'lucide-react';
import { apiFetch } from '../api';

interface Props {
  profile: any;
}

export const ContactsPage: React.FC<Props> = ({ profile }) => {
  const accountId = profile?.account_id || profile?.accounts?.[0]?.id || 1;
  const [contacts, setContacts] = useState<any[]>([]);
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');

  const load = async () => {
    const res = await apiFetch<any>(`/api/v1/accounts/${accountId}/contacts`);
    setContacts(res?.payload || []);
  };

  useEffect(() => {
    load();
  }, [accountId]);

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    await apiFetch(`/api/v1/accounts/${accountId}/contacts`, {
      method: 'POST',
      body: JSON.stringify({ name, email }),
    });
    setName('');
    setEmail('');
    load();
  };

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100 p-6">
      <div className="max-w-4xl mx-auto space-y-6">
        <div className="flex items-center justify-between">
          <Link to="/" className="flex items-center gap-1.5 text-sm text-slate-400 hover:text-white">
            <ArrowLeft className="h-4 w-4" /> Back to Inbox
          </Link>
          <div className="flex items-center gap-2 text-lg font-bold text-white">
            <Users className="h-5 w-5 text-indigo-400" /> Contacts
          </div>
        </div>

        <form
          onSubmit={handleCreate}
          className="rounded-2xl border border-slate-800 bg-slate-900/60 p-5 flex flex-wrap gap-3"
        >
          <input
            type="text"
            required
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="Contact name"
            className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white"
          />
          <input
            type="email"
            required
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            placeholder="email@example.com"
            className="flex-1 rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white"
          />
          <button
            type="submit"
            className="flex items-center gap-1 rounded-lg bg-indigo-500 px-4 py-2 text-xs font-semibold text-white"
          >
            <Plus className="h-4 w-4" /> Add Contact
          </button>
        </form>

        <div className="rounded-2xl border border-slate-800 bg-slate-900/60 divide-y divide-slate-800">
          {contacts.length === 0 ? (
            <div className="p-8 text-center text-xs text-slate-500">No contacts yet.</div>
          ) : (
            contacts.map((c) => (
              <div key={c.id} className="px-5 py-3 flex items-center justify-between text-sm">
                <div>
                  <div className="font-medium text-white">{c.name || 'Unnamed'}</div>
                  <div className="text-xs text-slate-400">{c.email || c.phone_number || '—'}</div>
                </div>
                <span className="text-xs text-slate-500">#{c.id}</span>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
