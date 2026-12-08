import { randomBytes } from 'node:crypto';
import { hashPassword, installUsers } from '../../../src/store/users.js';

export const secret = () => randomBytes(24).toString('hex');

export function seedAdminPassword(db, password) {
  const users = installUsers(db);
  db.sql.prepare('UPDATE users SET password_hash = ? WHERE id = 1').run(hashPassword(password));
  return users;
}
