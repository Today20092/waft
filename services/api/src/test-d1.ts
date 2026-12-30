// Tests only: D1 over an in-memory SQLite with every real migration, enough of D1's API for the
// Worker's routes (prepare, bind, first, run, all, batch).
import { readdirSync, readFileSync } from 'node:fs'
import { DatabaseSync, type SQLInputValue } from 'node:sqlite'
import { URL } from 'node:url'

export function testD1() {
	const db = new DatabaseSync(':memory:')
	const dir = new URL('../migrations/', import.meta.url)
	for (const file of readdirSync(dir)
		.filter((f) => f.endsWith('.sql'))
		.sort())
		db.exec(readFileSync(new URL(file, dir), 'utf8'))
	const statement = (sql: string, args: SQLInputValue[] = []) => ({
		bind: (...more: SQLInputValue[]) => statement(sql, more),
		first: async () => db.prepare(sql).get(...args) ?? null,
		run: async () => ({
			meta: { changes: db.prepare(sql).run(...args).changes },
		}),
		all: async () => ({ results: db.prepare(sql).all(...args) }),
		allNow: () => ({ results: db.prepare(sql).all(...args) }),
	})
	const DB = {
		prepare: (sql: string) => statement(sql),
		batch: async (list: ReturnType<typeof statement>[]) => {
			db.exec('BEGIN')
			try {
				// In one go: a second batch can't begin inside this one.
				const results = list.map((s) => s.allNow())
				db.exec('COMMIT')
				return results
			} catch (e) {
				db.exec('ROLLBACK')
				throw e
			}
		},
	}
	return { db, DB: DB as unknown as D1Database }
}
