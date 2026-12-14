import { createBrowserRouter, Navigate } from "react-router";
import Apps from "@/pages/Apps";
import Home from "@/pages/Home";
import Jobs from "@/pages/Jobs";
import Login from "@/pages/Login";
import Profile from "@/pages/Profile";
import Root from "@/pages/Root";
import SignUp from "@/pages/SignUp";
import Users from "@/pages/Users";

const router = createBrowserRouter(
  [
    {
      path: "/",
      element: <Root />,
      children: [
        { index: true, element: <Home /> },
        { path: "login", element: <Login /> },
        { path: "sign-up", element: <SignUp /> },
        { path: "users", element: <Users /> },
        { path: "apps", element: <Apps /> },
        { path: "jobs", element: <Jobs /> },
        { path: "profile", element: <Profile /> },
        { path: "*", element: <Navigate to="/" replace /> },
      ],
    },
  ],
  { basename: "/admin" },
);

export default router;
