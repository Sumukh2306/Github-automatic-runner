import { NextFunction, Request, Response } from "express";
import jwt from "jsonwebtoken";

export interface SessionPayload {
  user_id: number;
  github_login: string;
}

export interface AuthedRequest extends Request {
  user_id?: number;
  github_login?: string;
}

export function authMiddleware(
  req: AuthedRequest,
  res: Response,
  next: NextFunction
): void {
  const header = req.headers.authorization;
  if (!header || !header.startsWith("Bearer ")) {
    res.status(401).json({ error: "missing bearer token" });
    return;
  }

  const token = header.slice("Bearer ".length);
  const secret = process.env.JWT_SECRET;
  if (!secret) {
    res.status(500).json({ error: "server misconfigured: missing JWT_SECRET" });
    return;
  }

  try {
    const payload = jwt.verify(token, secret) as SessionPayload;
    req.user_id = payload.user_id;
    req.github_login = payload.github_login;
    next();
  } catch {
    res.status(401).json({ error: "invalid or expired token" });
  }
}
