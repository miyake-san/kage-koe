import { memo } from "react";

import { activeSession, type App, type AppState } from "../core/app";
import { clock, duration, highlight, sessionTitle, statusLabel, when } from "../core/text";
import { useRoving } from "./roving";

type Props = Pick<AppState, "core" | "list" | "search" | "selected"> & {
  app: Pick<App, "search" | "select" | "loadList" | "loadMore">;
};

/** `memo`: digitar nas notas não pode redesenhar a lista. */
export const Sidebar = memo(function Sidebar({ core, list, search, selected, app }: Props) {
  return (
    <aside className="sidebar" aria-label="Sessões">
      <div className="search">
        <input
          type="search"
          value={search.query}
          maxLength={500}
          placeholder="Buscar nas sessões"
          aria-label="Buscar nas sessões"
          onChange={(event) => app.search(event.target.value)}
        />
      </div>
      {search.query.trim() ? (
        <Results search={search} selected={selected} app={app} />
      ) : (
        <Sessions core={core} list={list} selected={selected} app={app} />
      )}
    </aside>
  );
});

function Sessions({ core, list, selected, app }: Omit<Props, "search">) {
  const { items } = list;
  const at = items.findIndex((item) => item.session_id === selected);
  const roving = useRoving(at, items.length);
  const active = activeSession(core);
  const now = new Date();

  if (items.length === 0) {
    if (list.failure) {
      return (
        <div className="empty" role="alert">
          <p>A lista não abriu. {list.failure.text}</p>
          <button type="button" onClick={() => void app.loadList()}>
            Tentar de novo
          </button>
        </div>
      );
    }
    return (
      <div className="empty" role="status">
        {list.loading ? (
          <p>Carregando as sessões…</p>
        ) : (
          <>
            <p>Nenhuma sessão ainda.</p>
            <p>
              Clique em Gravar ou use <kbd>⌘⇧R</kbd> em qualquer lugar.
            </p>
          </>
        )}
      </div>
    );
  }
  return (
    <div
      className="scroll"
      onScroll={({ currentTarget: el }) => {
        if (el.scrollHeight - el.scrollTop - el.clientHeight < 400) void app.loadMore();
      }}
    >
      <ul className="rows" {...roving.list}>
        {items.map((item, i) => {
          const live = item.session_id === active;
          return (
            <li key={item.session_id}>
              <button
                type="button"
                className="row"
                aria-current={i === at ? "true" : undefined}
                data-roving={i}
                tabIndex={i === roving.stop ? 0 : -1}
                onClick={() => app.select(item.session_id)}
              >
                <span className="row-title" dir="auto">
                  {sessionTitle(item.title)}
                </span>{" "}
                <span className="row-meta">
                  <span>{when(item.started_at, now)}</span>{" "}
                  {item.duration_ms > 0 && <span>{duration(item.duration_ms)}</span>}{" "}
                  <span className={live ? "status live" : `status ${item.status}`}>
                    {statusLabel(item.status, live)}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      {list.failure && (
        <p className="more" role="alert">
          A lista não foi atualizada. {list.failure.text}
        </p>
      )}
      {list.hasMore && (
        <p className="more">
          <button type="button" disabled={list.loadingMore} onClick={() => void app.loadMore()}>
            {list.loadingMore ? "Carregando…" : "Carregar mais"}
          </button>
        </p>
      )}
    </div>
  );
}

function Results({ search, selected, app }: Pick<Props, "search" | "selected" | "app">) {
  const hits = search.hits ?? [];
  const at = hits.findIndex((hit) => hit.session_id === selected);
  const roving = useRoving(at, hits.length);
  const now = new Date();
  const summary = search.failure
    ? `A busca falhou. ${search.failure.text}`
    : search.searching
      ? "Buscando…"
      : search.hits === null
        ? "Digite ao menos uma letra ou número."
        : hits.length === 0
          ? "Nada encontrado."
          : hits.length === 1
            ? "1 sessão"
            : `${hits.length} sessões`;

  return (
    <div className="scroll">
      <p className="found" role="status">
        {summary}
      </p>
      <ul className="rows" {...roving.list}>
        {hits.map((hit, i) => (
          <li key={hit.session_id}>
            <button
              type="button"
              className="row"
              aria-current={i === at ? "true" : undefined}
              data-roving={i}
              tabIndex={i === roving.stop ? 0 : -1}
              onClick={() => app.select(hit.session_id, hit.matched_start_ms)}
            >
              <span className="row-title" dir="auto">
                {sessionTitle(hit.title)}
              </span>{" "}
              <span className="snippet" dir="auto">
                {highlight(hit.snippet, search.hitsFor).map((piece, p) =>
                  piece.hit ? <mark key={p}>{piece.text}</mark> : piece.text,
                )}
              </span>{" "}
              <span className="row-meta">
                <span>{when(hit.started_at, now)}</span>{" "}
                {hit.matched_start_ms !== null && <span>em {clock(hit.matched_start_ms)}</span>}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
