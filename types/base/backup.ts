import { ns, unique, indexed, noFreeze } from "../lib";

/** The scope of a backup reader: the tenants a drone account of the operator tenant with the
 * profile `base:backupReader` reads through the backup routes. Lies in the park room of `base` in
 * the operator tenant and is written only through the operator routes (`base.managed` for every
 * order); at most one per drone. `drone` is the drone account, `tenants` the ids of the tenants it
 * reads, `allTenants` every tenant, also those created later. Ids of tenants purged meanwhile stay
 * and reach nothing; without a scope the right reaches no tenant. An ended scope keeps its object
 * with no tenants (the drone stays unique, deleted objects included). */
@ns("base") @noFreeze
export class BackupScope {
  @unique @indexed drone!: string;
  tenants?: string[];
  allTenants?: boolean;
}
