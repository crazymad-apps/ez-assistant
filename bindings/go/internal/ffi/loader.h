#pragma once
int ez_load(const char *path);
void *ez_start(const char *json);
void *ez_complete(const char *json);
void ez_cancel(void *turn);
char *ez_next(void *turn, const char *json);
void ez_release(char *response);
void ez_close(void *turn);
